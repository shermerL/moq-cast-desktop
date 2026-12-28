//! Nearby discovery and direct-only MoQ session ownership.

pub(crate) mod discovery;
#[path = "../../../shared/nearby-quality/redial.rs"]
mod redial;
pub(crate) mod security;
pub(crate) mod session;

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use moq_tokio::mdns;
use thiserror::Error;

use self::{
    discovery::{PeerRecord, PeerRegistry, PeerUpdate},
    session::{
        SessionEvent, SessionFoundation, SessionSubject, TransportDirection, TransportPhase,
    },
};
use crate::remote;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DialRole {
    Active,
    Passive,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PeerSession {
    Waiting,
    Connecting,
    Connected,
    Rejected,
    Failed,
    Disconnected,
}

impl PeerSession {
    pub(crate) fn connection(self) -> moqcast_lan_state::Connection {
        use moqcast_lan_state::Connection;
        match self {
            Self::Waiting => Connection::Unknown,
            Self::Connecting => Connection::Connecting,
            Self::Connected => Connection::Connected,
            Self::Rejected => Connection::Rejected,
            Self::Failed => Connection::Failed,
            Self::Disconnected => Connection::Disconnected,
        }
    }

    pub(crate) fn is_active(self) -> bool {
        matches!(self, Self::Connecting | Self::Connected)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PeerStatus {
    pub(crate) capabilities: Option<mdns_avcaps::Capabilities>,
    pub(crate) bandwidth: moqcast_lan_state::bandwidth::View,
    pub(crate) id: String,
    pub(crate) ordinal: u64,
    pub(crate) discovered: bool,
    pub(crate) role: DialRole,
    pub(crate) session: PeerSession,
    pub(crate) transport_generation: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Event {
    Peer(PeerStatus),
    PeerRemoved(String),
    InboundCount(usize),
    InboundRejected,
    Screen(remote::Update),
    DiscoveryStopped,
    ListenerStopped,
}

#[derive(Debug, Error)]
pub(crate) enum StartError {
    #[error("direct listener could not start")]
    Listener(#[from] session::StartError),
    #[error("nearby discovery could not start")]
    Discovery(#[from] mdns::Error),
}

struct PendingConnection {
    record: PeerRecord,
    status: PeerStatus,
}

impl PendingConnection {
    async fn complete(&mut self, sessions: &mut SessionFoundation) -> PeerStatus {
        match sessions.connect(&self.record).await {
            Ok(transport) => {
                self.status.bandwidth = transport.bandwidth;
                self.status.session = PeerSession::Connecting;
                self.status.transport_generation = Some(transport.state.generation());
            }
            Err(_) => {
                self.status.bandwidth = Default::default();
                self.status.session = PeerSession::Failed;
                self.status.transport_generation = None;
            }
        }
        self.status.clone()
    }
}

pub(crate) struct Services {
    discovery: mdns::Discovery,
    discovery_active: bool,
    sessions_active: bool,
    remote_active: bool,
    registry: PeerRegistry,
    sessions: SessionFoundation,
    remote: remote::Directory,
    peers: BTreeMap<String, PeerStatus>,
    inbound: BTreeSet<u64>,
    pending: VecDeque<Event>,
    next_ordinal: u64,
    connecting: Option<PendingConnection>,
    redials: redial::Redials,
}

impl Services {
    pub(crate) async fn start() -> Result<Self, StartError> {
        moq_tokio::crypto::install_default();
        let bound = SessionFoundation::bind("[::]:0".parse().expect("valid listener bind"))?;
        let advertisement = bound.advertisement().clone();
        let app = "moqcast".parse::<mdns::App>().expect("valid LAN app name");
        #[cfg(feature = "publish")]
        let local = Some(crate::nearby_media::local());
        #[cfg(not(feature = "publish"))]
        let local = None;
        let txt = crate::nearby_capabilities::registration(local);
        let discovery = mdns::Config::new(app, advertisement.addr.port())
            .with_fingerprint(advertisement.fingerprint)
            .advertise_with_txt(txt)
            .await?;
        tracing::info!(
            stage = "discovery",
            listen_port = advertisement.addr.port(),
            "Nearby advertisement ready"
        );
        let registry = PeerRegistry::new(discovery.id());
        let sessions = bound
            .start_nearby(discovery.credential().to_owned(), Some(discovery.id()))
            .await?;
        tracing::info!(stage = "discovery", "Nearby listener and discovery ready");
        let remote = remote::Directory::start(sessions.receive_origin(), discovery.id().to_owned());

        Ok(Self {
            discovery,
            discovery_active: true,
            sessions_active: true,
            remote_active: true,
            registry,
            sessions,
            remote,
            peers: BTreeMap::new(),
            inbound: BTreeSet::new(),
            pending: VecDeque::new(),
            next_ordinal: 0,
            connecting: None,
            redials: Default::default(),
        })
    }

    pub(crate) async fn recv(&mut self) -> Option<Event> {
        loop {
            if let Some(event) = self.pending.pop_front() {
                return Some(event);
            }

            if let Some(connecting) = self.connecting.as_mut() {
                let status = connecting.complete(&mut self.sessions).await;
                self.connecting = None;
                self.peers.insert(status.id.clone(), status.clone());
                self.pending.push_back(Event::Peer(status));
                continue;
            }

            let input = tokio::select! {
                event = self.discovery.recv_with_txt(), if self.discovery_active => Input::Discovery(event),
                event = self.sessions.recv(), if self.sessions_active => Input::Session(event),
                (id, generation) = self.redials.next(), if self.discovery_active => Input::Redial(id, generation),
                event = self.remote.recv(), if self.remote_active => Input::Remote(event),
                else => return None,
            };
            self.handle_input(input);
        }
    }

    pub(crate) async fn shutdown(self) -> Result<(), String> {
        let mut errors = crate::cleanup::Errors::default();
        errors.result("directory", self.remote.stop().await);
        errors.result("sessions", self.sessions.shutdown().await);
        drop(self.discovery);
        errors.finish()
    }

    pub(crate) fn remote_broadcast(&self, path: &str) -> Option<moq_net::broadcast::Consumer> {
        self.remote.broadcast(path)
    }

    pub(crate) fn local_peer_id(&self) -> &str {
        self.discovery.id()
    }

    pub(crate) fn receive_origin(&self) -> moq_net::origin::Consumer {
        self.sessions.receive_origin().consume()
    }

    pub(crate) fn sharing(&self) -> Option<crate::nearby_quality::link::sharing::Sharing> {
        self.sessions.sharing()
    }

    pub(crate) fn publish_origin(&self) -> moq_net::origin::Producer {
        self.sessions.publish_origin()
    }

    pub(crate) fn publish_allocators(&self) -> crate::relay::NearbyPeers {
        self.sessions.publish_allocators()
    }

    fn handle_input(&mut self, input: Input) {
        match input {
            Input::Discovery(Some((mdns::Event::Found(peer), txt))) => {
                self.found(peer, crate::nearby_capabilities::read(&txt))
            }
            Input::Discovery(Some((mdns::Event::Lost(id), _))) => self.lost(&id),
            Input::Discovery(Some(_)) => {}
            Input::Discovery(None) => {
                self.discovery_active = false;
                for status in self.peers.values_mut() {
                    status.capabilities = None;
                }
                self.pending.push_back(Event::DiscoveryStopped);
            }
            Input::Redial(id, generation) => {
                if let Some(status) = self.peers.get(&id)
                    && status.discovered
                    && status.role == DialRole::Active
                    && status.session == PeerSession::Disconnected
                    && status.transport_generation == Some(generation)
                    && let Some(record) = self.registry.get(&id)
                    && let Some(previous) = self.sessions.redial_record(&id, generation)
                    && previous.same_advertisement(record)
                {
                    self.connecting = Some(PendingConnection {
                        record: record.clone(),
                        status: status.clone(),
                    });
                }
            }
            Input::Session(Some(SessionEvent::Transport(update))) => {
                self.transport(update);
            }
            Input::Session(Some(SessionEvent::ListenerStopped)) => {
                self.pending.push_back(Event::ListenerStopped);
            }
            Input::Session(None) => self.sessions_active = false,
            Input::Remote(Some(update)) => self.pending.push_back(Event::Screen(update)),
            Input::Remote(None) => self.remote_active = false,
        }
    }

    fn found(&mut self, peer: mdns::Peer, capabilities: Option<mdns_avcaps::Capabilities>) {
        let should_dial = self.discovery.should_dial(&peer.id);
        tracing::debug!(
            stage = "discovery",
            peer_id = %peer.id,
            addresses = ?peer.addrs,
            address_count = peer.addrs.len(),
            should_dial,
            "Nearby discovery delivered Found"
        );
        let found = PeerRecord::from_mdns(peer);
        let id = found.id.clone();
        let update = self.registry.found(found);
        if update == PeerUpdate::Unchanged
            && let Some(status) = self.peers.get_mut(&id)
            && status.capabilities != capabilities
        {
            status.capabilities = capabilities;
            self.pending.push_back(Event::Peer(status.clone()));
            return;
        }
        let record = self
            .registry
            .get(&id)
            .expect("a found peer remains registered")
            .clone();

        let role = if should_dial {
            DialRole::Active
        } else {
            DialRole::Passive
        };
        let ordinal = match self.peers.get(&record.id) {
            Some(peer) => peer.ordinal,
            None => {
                self.next_ordinal = self.next_ordinal.saturating_add(1);
                self.next_ordinal
            }
        };
        let previous = self.peers.get(&record.id).cloned();
        let mut status = PeerStatus {
            capabilities,
            bandwidth: previous
                .as_ref()
                .map(|peer| peer.bandwidth.clone())
                .unwrap_or_default(),
            id: record.id.clone(),
            ordinal,
            discovered: true,
            role,
            session: previous
                .as_ref()
                .map_or(PeerSession::Waiting, |peer| peer.session),
            transport_generation: previous.and_then(|peer| peer.transport_generation),
        };

        if role == DialRole::Passive {
            status.bandwidth = Default::default();
            status.session = PeerSession::Waiting;
            status.transport_generation = None;
        } else if should_connect(update, status.session)
            // Lost removes the discovery record, but an attributed dial can survive it.
            || (update == PeerUpdate::Added && self.sessions.replaces_listener(&record))
        {
            self.redials.cancel(&id);
            self.connecting = Some(PendingConnection { record, status });
            return;
        }

        self.peers.insert(record.id, status.clone());
        self.pending.push_back(Event::Peer(status));
    }

    fn lost(&mut self, id: &str) {
        self.redials.cancel(id);
        if !self.registry.lost(id) {
            return;
        }
        let Some(mut status) = self.peers.remove(id) else {
            return;
        };
        status.discovered = false;
        status.capabilities = None;
        if retain_after_lost(&status) {
            self.peers.insert(id.to_owned(), status.clone());
            self.pending.push_back(Event::Peer(status));
        } else {
            self.pending.push_back(Event::PeerRemoved(id.to_owned()));
        }
    }

    fn transport(&mut self, update: session::TransportUpdate) {
        match update.subject {
            SessionSubject::Peer(id) => {
                debug_assert_eq!(update.state.direction(), TransportDirection::Outbound);
                let Some(status) = self.peers.get_mut(&id) else {
                    return;
                };
                if status.transport_generation != Some(update.state.generation()) {
                    return;
                }
                let generation = update.state.generation();
                if self.discovery_active
                    && status.discovered
                    && status.role == DialRole::Active
                    && status.session == PeerSession::Connected
                    && self.sessions.redial_record(&id, generation).is_some()
                {
                    self.redials.schedule(&id, generation);
                }
                status.bandwidth = update.bandwidth;
                status.session = map_phase(update.state.phase());
                let status = status.clone();
                self.pending.push_back(Event::Peer(status.clone()));
                if !status.discovered && !status.session.is_active() {
                    self.peers.remove(&id);
                    self.pending.push_back(Event::PeerRemoved(id));
                }
            }
            SessionSubject::Inbound(id) => {
                debug_assert_eq!(update.state.direction(), TransportDirection::Inbound);
                let previous_count = self.inbound.len();
                match update.state.phase() {
                    TransportPhase::Connected => {
                        self.inbound.insert(id);
                    }
                    TransportPhase::Rejected => {
                        self.inbound.remove(&id);
                        self.pending.push_back(Event::InboundRejected);
                    }
                    TransportPhase::Failed | TransportPhase::Disconnected => {
                        self.inbound.remove(&id);
                    }
                    TransportPhase::Connecting => {}
                }
                if self.inbound.len() != previous_count {
                    self.pending
                        .push_back(Event::InboundCount(self.inbound.len()));
                }
            }
        }
    }
}

enum Input {
    Redial(String, u64),
    Discovery(Option<(mdns::Event, mdns::TxtSnapshot)>),
    Session(Option<SessionEvent>),
    Remote(Option<remote::Update>),
}

fn should_connect(update: PeerUpdate, phase: PeerSession) -> bool {
    match update {
        PeerUpdate::IdentityReplaced => true,
        PeerUpdate::Added | PeerUpdate::CandidatesMerged if phase == PeerSession::Connecting => {
            true
        }
        PeerUpdate::Added | PeerUpdate::CandidatesMerged | PeerUpdate::Unchanged => matches!(
            phase,
            PeerSession::Waiting
                | PeerSession::Rejected
                | PeerSession::Failed
                | PeerSession::Disconnected
        ),
    }
}

fn retain_after_lost(peer: &PeerStatus) -> bool {
    // Inbound sessions do not authenticate a remote mDNS identity.
    moqcast_lan_state::Peer {
        discovered: false,
        connection: if peer.role == DialRole::Active {
            peer.session.connection()
        } else {
            moqcast_lan_state::Connection::Unknown
        },
        available: false,
    }
    .visible()
}

fn map_phase(phase: TransportPhase) -> PeerSession {
    match phase {
        TransportPhase::Connecting => PeerSession::Connecting,
        TransportPhase::Connected => PeerSession::Connected,
        TransportPhase::Rejected => PeerSession::Rejected,
        TransportPhase::Failed => PeerSession::Failed,
        TransportPhase::Disconnected => PeerSession::Disconnected,
    }
}

#[cfg(test)]
#[path = "../../../shared/nearby-txt-tests.rs"]
mod txt;

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{DialRole, PeerSession, PeerStatus, retain_after_lost, should_connect};
    use crate::network::discovery::PeerUpdate;

    fn status(role: DialRole, session: PeerSession) -> PeerStatus {
        PeerStatus {
            capabilities: None,
            bandwidth: Default::default(),
            id: "peer".to_owned(),
            ordinal: 1,
            discovered: false,
            role,
            session,
            transport_generation: Some(3),
        }
    }

    #[test]
    fn nearby_contract_lost_keeps_only_an_attributed_active_session() {
        assert!(retain_after_lost(&status(
            DialRole::Active,
            PeerSession::Connected
        )));
        assert!(retain_after_lost(&status(
            DialRole::Active,
            PeerSession::Connecting
        )));
        assert!(!retain_after_lost(&status(
            DialRole::Passive,
            PeerSession::Waiting
        )));
        assert!(!retain_after_lost(&status(
            DialRole::Passive,
            PeerSession::Connected
        )));
    }

    #[test]
    fn late_candidates_reach_a_pending_dial_without_restarting_healthy_sessions() {
        assert!(
            should_connect(PeerUpdate::Added, PeerSession::Connecting),
            "a new candidate after Lost must reach the current attempt"
        );
        assert!(should_connect(
            PeerUpdate::CandidatesMerged,
            PeerSession::Connecting
        ));
        assert!(!should_connect(
            PeerUpdate::Unchanged,
            PeerSession::Connecting
        ));
        assert!(!should_connect(
            PeerUpdate::CandidatesMerged,
            PeerSession::Connected
        ));
    }

    #[test]
    fn merged_candidates_do_not_replace_a_healthy_session() {
        assert!(!should_connect(
            PeerUpdate::CandidatesMerged,
            PeerSession::Connected
        ));
        assert!(should_connect(
            PeerUpdate::CandidatesMerged,
            PeerSession::Failed
        ));
        assert!(should_connect(
            PeerUpdate::IdentityReplaced,
            PeerSession::Connected
        ));
        assert!(!should_connect(PeerUpdate::Added, PeerSession::Connected));
        assert!(should_connect(PeerUpdate::Unchanged, PeerSession::Failed));
        assert!(!should_connect(
            PeerUpdate::Unchanged,
            PeerSession::Connected
        ));
    }

    #[tokio::test]
    #[ignore = "requires the macOS local network and mDNS sockets"]
    async fn two_local_services_discover_and_open_one_direct_session() {
        let mut first = super::Services::start().await.expect("first services");
        let mut second = super::Services::start().await.expect("second services");
        let ids = [
            first.local_peer_id().to_owned(),
            second.local_peer_id().to_owned(),
        ];
        let mut seen = [false; 2];
        #[cfg(feature = "publish")]
        let expected =
            Some(mdns_avcaps::Capabilities::from_txt_value(crate::nearby_media::local()).unwrap());
        #[cfg(not(feature = "publish"))]
        let expected = None;
        let mut connected = false;
        let mut inbound = false;

        tokio::time::timeout(Duration::from_secs(15), async {
            while !(connected && inbound && seen == [true; 2]) {
                let (remote, event) = tokio::select! {
                    event = first.recv() => (1, event),
                    event = second.recv() => (0, event),
                };
                match event.expect("service event") {
                    super::Event::Peer(peer) if peer.id == ids[remote] => {
                        if peer.discovered {
                            assert_eq!(peer.capabilities, expected);
                            seen[remote] = true;
                        }
                        connected |= peer.session == PeerSession::Connected;
                    }
                    super::Event::InboundCount(count) => inbound |= count > 0,
                    _ => {}
                }
            }
        })
        .await
        .expect("services discovered and connected");

        first.shutdown().await.unwrap();
        second.shutdown().await.unwrap();
    }
}

#[cfg(all(test, feature = "publish"))]
mod watch_fixture;
