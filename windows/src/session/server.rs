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

pub(super) async fn accept(
    request: moq_tokio::server::Request,
    credential: &str,
    origins: SessionOrigins,
) -> Result<moq_net::Session, AcceptError> {
    if !authorized(request.path(), credential) {
        request.reject(moq_net::SessionError::Unauthorized);
        return Err(AcceptError::Unauthorized);
    }
    Ok(
        super::transport::Screens::new(&origins.publish, &origins.receive)?
            .accept(request, origins.sharing.as_ref())
            .await?,
    )
}

pub(super) async fn run_listener(
    mut listener: moq_tokio::Listener,
    credential: String,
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
        let credential = credential.clone();
        let origins = origins.clone();
        let allocators = allocators.clone();
        sessions.spawn(async move {
            match accept(request, &credential, origins).await {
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
