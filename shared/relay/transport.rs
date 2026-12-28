use moq_tokio::{Client, Connecting, Connection};
use std::{collections::BTreeMap, future::Future, pin::Pin};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Phase {
    #[default]
    Disconnected,
    Connecting,
    Connected,
    Disconnecting,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selection {
    pub(crate) generation: Generation,
    pub(crate) path: String,
    pub(crate) revision: u64,
}

/// A visible broadcast prefix relative to the scope of the connected relay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishPrefix(String);

impl PublishPrefix {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        let prefix = value.strip_suffix('/').unwrap_or(value);
        if prefix.split('/').any(|segment| {
            segment.is_empty()
                || segment.starts_with('.')
                || segment.chars().any(|c| {
                    c.is_control() || c.is_whitespace() || matches!(c, '?' | '#' | '\\' | '%' | '*')
                })
        }) {
            return None;
        }
        // Reserve the final component for the publication UUID.
        let path = moq_net::Path::new(prefix).ok()?;
        path.join(&moq_net::Path::new(&uuid::Uuid::nil().to_string()).ok()?)
            .ok()?;
        Some(Self(prefix.to_owned()))
    }

    pub(crate) fn broadcast_path(&self) -> String {
        format!("{}/{}", self.0, uuid::Uuid::new_v4())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub(crate) lifecycle: Lifecycle<Phase>,
    pub(crate) server: String,
    pub(crate) entries: BTreeMap<String, u64>,
    pub(crate) error: Option<String>,
    pub(crate) version: Option<String>,
    pub(crate) watch_request: u64,
    pub(crate) publish_request: u64,
}

impl Default for Snapshot {
    fn default() -> Self {
        Self {
            lifecycle: Lifecycle::new(Phase::Disconnected),
            server: String::new(),
            entries: BTreeMap::new(),
            error: None,
            version: None,
            watch_request: 0,
            publish_request: 0,
        }
    }
}

impl Snapshot {
    pub(crate) fn contains(&self, selection: &Selection) -> bool {
        self.lifecycle.phase() == Phase::Connected
            && self.lifecycle.generation() == selection.generation
            && self.entries.get(&selection.path) == Some(&selection.revision)
    }
}

// Never derive Debug: the URL can contain credentials in its query or path.
#[derive(Clone, PartialEq, Eq)]
pub struct Config {
    url: url::Url,
    fingerprint: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ConfigError {
    Url,
    Scheme,
    Fingerprint,
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RelayConfig")
            .field("server", &self.summary())
            .finish_non_exhaustive()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Endpoint {
    scheme: String,
    host: String,
    port: u16,
}

impl Config {
    pub(crate) fn endpoint(&self) -> Endpoint {
        Endpoint {
            scheme: self.url.scheme().to_owned(),
            host: self
                .url
                .host_str()
                .expect("validated Relay host")
                .to_ascii_lowercase(),
            // Bind pins to the entered endpoint, including the HTTP bootstrap port.
            port: self.url.port_or_known_default().unwrap_or(443),
        }
    }

    pub(crate) fn parse(address: &str, fingerprint: &str) -> Result<Self, ConfigError> {
        let url = url::Url::parse(address.trim()).map_err(|_| ConfigError::Url)?;
        if !matches!(url.scheme(), "http" | "https" | "moqt")
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return Err(ConfigError::Scheme);
        }
        let fingerprint = fingerprint.trim();
        if !fingerprint.is_empty() {
            moq_tokio::tls::parse_fingerprint(fingerprint).map_err(|_| ConfigError::Fingerprint)?;
        }
        Ok(Self {
            url,
            fingerprint: (!fingerprint.is_empty()).then(|| fingerprint.to_owned()),
        })
    }

    pub(crate) fn summary(&self) -> String {
        // Even an authorization scope in the path may be private.
        format!(
            "{}://{}{}",
            self.url.scheme(),
            self.url.host().expect("validated host"),
            self.url
                .port()
                .map(|port| format!(":{port}"))
                .unwrap_or_default()
        )
    }

    fn client(&self, receive: moq_net::origin::Producer) -> Result<Client, String> {
        moq_tokio::crypto::install_default();
        let mut config = moq_tokio::client::Config::default();
        if self.url.scheme() == "http" {
            // HTTP is only for fingerprint discovery. Never race WebTransport with plaintext ws://.
            config.connect.websocket.enabled = Some(false);
        }
        if let Some(pin) = &self.fingerprint {
            config.connect.tls.fingerprint = vec![pin.clone()];
        }
        config
            .init()
            .map(|client| client.with_subscriber(receive).with_reconnect(false))
            .map_err(|_| "Could not initialize the relay client or certificate trust".to_owned())
    }
}

pub(crate) enum Event {
    Connected,
    Announcement(moq_net::origin::RouteEvent),
    Closed(String),
}

pub(crate) type Request =
    Pin<Box<dyn Future<Output = Result<moq_net::broadcast::Consumer, moq_net::Error>> + Send>>;

enum RelayConnection {
    Connecting(Connecting),
    Connected(Connection),
}

enum PublishBandwidthSource {
    Relay(moq_net::bandwidth::Allocator),
    #[allow(dead_code)]
    Nearby(NearbyPeers),
}

/// Keep the publishing origin and its uplink tied to the same authorized connection.
pub(crate) struct PublishTarget {
    pub(crate) sharing: Option<crate::nearby_quality::link::sharing::Sharing>,
    pub(crate) origin: moq_net::origin::Producer,
    bandwidth: PublishBandwidthSource,
    monitor: Option<moq_tokio::connection::Monitor>,
}

impl PublishTarget {
    pub(crate) fn monitor(&self) -> Option<moq_tokio::connection::Monitor> {
        self.monitor.clone()
    }
}

pub(crate) struct Owner {
    driver: tokio::task::JoinHandle<()>,
    client: Client,
    connection: RelayConnection,
    origin: moq_net::origin::Producer,
    publish: moq_net::origin::Producer,
    announcements: moq_net::origin::Routes,
    routes: BTreeMap<String, (u64, moq_net::Identity)>,
    revision: u64,
}

impl Owner {
    pub(crate) fn start(config: Config) -> Result<Self, String> {
        let (origin, driver) = moq_net::origin::Producer::new(moq_net::origin::Config::default());
        // Presence alone misses replacement of a stream at the same prefix.
        let announcements = origin.consume().routes();
        // Only this origin is exported. Remote announcements never flow back to the relay.
        let (publish, publish_driver) = moq_net::origin::Producer::new(Default::default());
        let client = config
            .client(origin.clone())?
            .with_publisher(publish.consume());
        let driver = tokio::spawn(async move {
            let _ = tokio::join!(
                moq_net::clock::run(driver),
                moq_net::clock::run(publish_driver)
            );
        });
        let connection = RelayConnection::Connecting(client.connect(config.url));
        Ok(Self {
            driver,
            client,
            connection,
            origin,
            publish,
            announcements,
            routes: BTreeMap::new(),
            revision: 0,
        })
    }

    pub(crate) async fn recv(&mut self) -> Event {
        let connection = match &self.connection {
            RelayConnection::Connecting(pending) => {
                // Dropping recv in a select must leave the same dial available to close.
                return match pending.clone().await {
                    Ok(connection) => {
                        tracing::info!(transport = ?connection.transport(), version = ?connection.version(), "relay connected");
                        self.connection = RelayConnection::Connected(connection);
                        Event::Connected
                    }
                    Err(error) => Event::Closed(connection_error(&error)),
                };
            }
            RelayConnection::Connected(connection) => connection,
        };
        tokio::select! {
            result = connection.closed() => Event::Closed(match result {
                Ok(()) => "Relay disconnected".into(),
                Err(error) => connection_error(&error),
            }),
            event = self.announcements.next() => match event {
                Some(event) => Event::Announcement(event),
                None => Event::Closed("Relay announcement stream ended".into()),
            }
        }
    }

    pub(crate) fn publish_target(&self, path: &str) -> Result<PublishTarget, &'static str> {
        let RelayConnection::Connected(connection) = &self.connection else {
            return Err("Relay is not connected.");
        };
        // Lite-07 closes the entire session for an announcement outside the
        // grant. Older versions without AUTH leave that check to the relay.
        if let Some(grant) = connection.auth().grant().peek() {
            if !grant.publish.matches(path) {
                return Err("Relay does not allow publishing to this prefix.");
            }
        } else if connection
            .version()
            .is_some_and(|v| v.as_str() == "moq-lite-07")
        {
            return Err("Relay has not confirmed publishing permissions yet.");
        }
        Ok(PublishTarget {
            sharing: None,
            origin: self.publish.clone(),
            bandwidth: PublishBandwidthSource::Relay(connection.allocator()),
            monitor: Some(connection.monitor()),
        })
    }

    pub(crate) fn monitor(&self) -> Option<moq_tokio::connection::Monitor> {
        match &self.connection {
            RelayConnection::Connecting(_) => None,
            RelayConnection::Connected(connection) => Some(connection.monitor()),
        }
    }

    pub(crate) fn start_publish(&self, state: &mut Snapshot, path: &str) -> Option<PublishTarget> {
        match self.publish_target(path) {
            Ok(target) => {
                state.error = None;
                Some(target)
            }
            Err(message) => {
                state.error = Some(message.into());
                None
            }
        }
    }

    pub(crate) fn version(&self) -> Option<String> {
        match &self.connection {
            RelayConnection::Connecting(_) => None,
            RelayConnection::Connected(connection) => connection.version().map(|v| v.to_string()),
        }
    }

    pub(crate) fn apply(&mut self, snapshot: &mut Snapshot, event: moq_net::origin::RouteEvent) {
        use moq_net::origin::RouteKind;
        let path = event.announce.prefix.to_string();
        let identity = event.announce.route.identity();
        let current = self.routes.get(&path).filter(|(_, old)| old == identity);
        let available = match event.kind {
            RouteKind::Start | RouteKind::Update | RouteKind::Restart => {
                event.announce.route.available()
            }
            RouteKind::End | RouteKind::Offline => false,
            _ => return,
        };
        if !available {
            // An unavailable replacement supersedes its predecessor. A late End
            // or Offline belongs only to the stream it names.
            if current.is_some() || event.kind == RouteKind::Restart {
                self.routes.remove(&path);
                snapshot.entries.remove(&path);
            }
            return;
        }
        let revision = match current {
            Some((revision, _)) => *revision,
            None => {
                self.revision = self
                    .revision
                    .checked_add(1)
                    .expect("relay revision exhausted");
                self.routes
                    .insert(path.clone(), (self.revision, identity.clone()));
                self.revision
            }
        };
        snapshot.entries.insert(path, revision);
    }

    pub(crate) fn request(&self, selection: &Selection) -> Option<Request> {
        let (revision, identity) = self.routes.get(&selection.path)?;
        if *revision != selection.revision {
            return None;
        }
        let request = self
            .origin
            .consume()
            .request(selection.path.as_str(), identity.clone());
        Some(Box::pin(request))
    }

    pub(crate) async fn close(self) -> Result<(), String> {
        let Self {
            driver,
            client,
            connection,
            origin,
            publish,
            announcements,
            ..
        } = self;
        drop(announcements);
        let result = match connection {
            RelayConnection::Connecting(pending) => pending.close().await,
            RelayConnection::Connected(connection) => connection.close().await,
        }
        .map_err(|_| "Relay connection cleanup failed".to_owned());
        client.close().await;
        drop(origin);
        drop(publish);
        let mut errors = crate::cleanup::Errors::default();
        errors.result("connection", result);
        errors.join("relay origin", driver.await, false);
        errors.finish()
    }
}

fn connection_error(error: &moq_tokio::Error) -> String {
    if error.is_auth() {
        return "Relay rejected the connection authorization".into();
    }
    match error {
        moq_tokio::Error::Tls(_) => "Relay certificate trust configuration failed",
        moq_tokio::Error::ConnectTimeout(_) => "Relay connection timed out",
        moq_tokio::Error::Connect(_) => "Relay rejected the connection authorization",
        _ => "Relay connection failed; check the server, certificate trust and protocol compatibility",
    }.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publication_identity_survives_process_restarts() {
        const CHILD: &str = "MOQCAST_TEST_UUID_CHILD";
        if std::env::var_os(CHILD).is_some() {
            println!(
                "fixture-id={}",
                PublishPrefix::parse("test").unwrap().broadcast_path()
            );
            return;
        }
        let generate = || {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "publication_identity_survives_process_restarts",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(output.status.success());
            let output = String::from_utf8(output.stdout).unwrap();
            let (_, suffix) = output.split_once("fixture-id=test/").unwrap();
            let id = uuid::Uuid::parse_str(suffix.lines().next().unwrap()).unwrap();
            assert_eq!(id.get_version_num(), 4);
            id
        };
        assert_ne!(generate(), generate());
    }

    #[test]
    fn prefix_must_fit_a_literal_publication_path_with_its_id() {
        for invalid in ["test/*", "test/**", "a*b", "a/../b", "a//b", "a\\b"] {
            assert!(PublishPrefix::parse(invalid).is_none(), "{invalid}");
        }
        let prefix = vec!["a"; moq_net::Path::MAX_PARTS].join("/");
        assert!(PublishPrefix::parse(&prefix).is_none());
        let max = "a".repeat(moq_net::Path::MAX_BYTES - 37);
        assert_eq!(
            PublishPrefix::parse(&max).unwrap().broadcast_path().len(),
            moq_net::Path::MAX_BYTES
        );
        assert!(PublishPrefix::parse(&format!("{max}a")).is_none());
    }

    #[test]
    fn explicit_trust_and_private_url_boundaries() {
        for url in [
            "http://name:secret@localhost/",
            "http://localhost/#secret",
            "moql://localhost/",
            "https://name:secret@localhost/",
            "https://localhost/#secret",
        ] {
            assert!(Config::parse(url, "").is_err());
        }
        let http = Config::parse("http://localhost/room?token=secret", "").unwrap();
        assert_eq!(http.summary(), "http://localhost");
        assert_eq!(http.endpoint().port, 80);
        assert!(
            http.endpoint()
                != Config::parse("http://localhost:443/", "")
                    .unwrap()
                    .endpoint()
        );
        assert!(Config::parse("http://localhost:4443/", "abcd").is_err());
        assert!(Config::parse("moqt://localhost:4443/test/?jwt=secret", "abcd").is_err());
        let c = Config::parse(
            "https://localhost:4443/private/?jwt=secret",
            &"ab".repeat(32),
        )
        .unwrap();
        assert_eq!(c.url.path(), "/private/");
        assert_eq!(c.url.query(), Some("jwt=secret"));
        assert_eq!(c.summary(), "https://localhost:4443");
        assert!(!format!("{c:?}").contains("secret"));
        assert!(!format!("{c:?}").contains("private"));
    }

    #[test]
    fn selection_requires_current_connection_and_exact_announcement() {
        let mut snapshot = Snapshot::default();
        let generation = snapshot.lifecycle.begin(Phase::Connected);
        snapshot.entries.insert("test/one".into(), 4);
        let selection = Selection {
            generation,
            path: "test/one".into(),
            revision: 4,
        };
        assert!(snapshot.contains(&selection));
        snapshot.entries.insert(selection.path.clone(), 5);
        assert!(!snapshot.contains(&selection));
        snapshot.entries.insert(selection.path.clone(), 4);
        snapshot.lifecycle.begin(Phase::Connected);
        assert!(!snapshot.contains(&selection));
    }
}

#[cfg(test)]
mod network_tests {
    use super::*;
    include!("network_tests.rs");
}
