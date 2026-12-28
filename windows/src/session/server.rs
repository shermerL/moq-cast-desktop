//! QUIC server ownership, advertisement identity, and inbound authorization.

use std::net::SocketAddr;

use thiserror::Error;
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinSet,
};

use super::{RuntimeEvent, SessionOrigins, TransportPhase, security::authorized};

#[derive(Clone, Debug)]
pub(crate) struct Advertisement {
    pub(crate) addr: SocketAddr,
    pub(crate) fingerprint: String,
}

#[derive(Debug, Error)]
pub(crate) enum StartError {
    #[error("listener did not bind a QUIC address")]
    MissingAddress,
    #[error("listener did not provide a certificate fingerprint")]
    MissingFingerprint,
    #[error(transparent)]
    Native(#[from] moq_tokio::Error),
}

#[derive(Debug, Error)]
pub(crate) enum AcceptError {
    #[error("LAN peer did not present this listener's credential")]
    Unauthorized,
    #[error(transparent)]
    Native(#[from] moq_tokio::Error),
}

pub(crate) struct BoundServer {
    server: moq_tokio::Server,
    advertisement: Advertisement,
}

impl BoundServer {
    pub(crate) fn advertisement(&self) -> &Advertisement {
        &self.advertisement
    }

    pub(super) async fn listen(self) -> Result<moq_tokio::Listener, StartError> {
        Ok(self.server.listen().await?)
    }
}

pub(crate) fn bind(bind: SocketAddr) -> Result<BoundServer, StartError> {
    moq_tokio::crypto::install_default();
    let mut config = moq_tokio::listen::Config::default();
    config.bind = Some(moq_tokio::listen::Bind::Addr(bind));
    config.tls.generate = vec!["moq-cast-windows".to_owned()];
    let server = config.init(moq_tokio::quic::Config::default())?;
    let addr = server.local_addr().ok_or(StartError::MissingAddress)?;
    let fingerprint = server
        .certificates()
        .fingerprints()
        .into_iter()
        .next()
        .ok_or(StartError::MissingFingerprint)?;
    Ok(BoundServer {
        server,
        advertisement: Advertisement { addr, fingerprint },
    })
}

#[cfg(test)]
pub(super) async fn accept(
    request: moq_tokio::server::Request,
    credential: &str,
    origins: SessionOrigins,
) -> Result<moq_net::Session, AcceptError> {
    accept_admitted(admit(request, credential, None, &origins)).await
}

fn admit(
    request: moq_tokio::server::Request,
    credential: &str,
    invites: Option<&crate::nearby_invite::Listener>,
    origins: &SessionOrigins,
) -> Option<crate::nearby_invite::Admitted> {
    let mesh = authorized(request.path(), credential);
    crate::nearby_invite::Admitted::new(
        request,
        mesh,
        invites,
        &origins.publish,
        &origins.receive,
        origins.sharing.as_ref(),
    )
}

async fn accept_admitted(
    admitted: Option<crate::nearby_invite::Admitted>,
) -> Result<moq_net::Session, AcceptError> {
    let request = admitted.ok_or(AcceptError::Unauthorized)?;
    Ok(request.accept().await?)
}

pub(super) async fn run_listener(
    mut listener: moq_tokio::Listener,
    credential: String,
    invites: Option<crate::nearby_invite::Listener>,
    origins: SessionOrigins,
    allocators: crate::relay::NearbyAllocators,
    events: mpsc::Sender<RuntimeEvent>,
    mut shutdown: oneshot::Receiver<()>,
) -> Result<(), String> {
    let mut errors = crate::cleanup::Errors::default();
    let mut inbound_id = 0_u64;
    let mut sessions = JoinSet::new();
    let stopped_unexpectedly = loop {
        let request = tokio::select! {
            _ = &mut shutdown => break false,
            request = listener.accept() => match request {
                Ok(request) => request,
                Err(error) => {
                    tracing::warn!(stage = "transport", %error, "Nearby listener stopped");
                    break true;
                }
            },
        };
        inbound_id = inbound_id.saturating_add(1);
        let id = inbound_id;
        tracing::debug!(
            stage = "transport",
            inbound_id = id,
            "inbound request reached application authorization"
        );
        let events = events.clone();
        let admitted = admit(request, &credential, invites.as_ref(), &origins);
        let allocators = allocators.clone();
        sessions.spawn(async move {
            match accept_admitted(admitted).await {
                Ok(session) => {
                    let _allocator = allocators.insert_inbound(id, session.allocator());
                    tracing::debug!(
                        stage = "transport",
                        inbound_id = id,
                        "inbound session established"
                    );
                    let _ = events
                        .send(RuntimeEvent::Inbound {
                            id,
                            phase: TransportPhase::Connected,
                        })
                        .await;
                    let reason = crate::bandwidth::inbound(&session, id).await;
                    drop(_allocator);
                    tracing::debug!(
                        stage = "transport",
                        inbound_id = id,
                        ?reason,
                        "inbound session closed"
                    );
                    let _ = events
                        .send(RuntimeEvent::Inbound {
                            id,
                            phase: TransportPhase::Disconnected,
                        })
                        .await;
                }
                Err(AcceptError::Unauthorized) => {
                    tracing::warn!(
                        stage = "auth",
                        inbound_id = id,
                        "inbound credential rejected"
                    );
                    let _ = events
                        .send(RuntimeEvent::Inbound {
                            id,
                            phase: TransportPhase::Rejected,
                        })
                        .await;
                }
                Err(AcceptError::Native(error)) => {
                    tracing::warn!(
                        stage = "transport",
                        inbound_id = id,
                        error = ?error,
                        authentication = error.is_auth(),
                        "inbound session setup failed"
                    );
                    let _ = events
                        .send(RuntimeEvent::Inbound {
                            id,
                            phase: TransportPhase::Failed,
                        })
                        .await;
                }
            }
        });
        while let Some(result) = sessions.try_join_next() {
            errors.join("inbound observer", result, false);
        }
    };
    drop(invites);
    listener.close().await;
    sessions.abort_all();
    while let Some(result) = sessions.join_next().await {
        errors.join("inbound observer", result, true);
    }
    if stopped_unexpectedly {
        tokio::select! {
            _ = events.send(RuntimeEvent::ListenerStopped) => {}
            _ = &mut shutdown => {}
        }
    }
    errors.finish()
}
