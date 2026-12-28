//! QUIC listener construction and inbound peer authorization.

#[cfg(test)]
use thiserror::Error;

use super::security::authorized;

#[cfg(test)]
#[derive(Debug, Error)]
pub(crate) enum AcceptError {
    #[error("LAN peer did not present this listener's credential")]
    Unauthorized,
    #[error(transparent)]
    Native(#[from] moq_tokio::Error),
}

pub(crate) fn build() -> Result<moq_tokio::Server, moq_tokio::Error> {
    moq_tokio::crypto::install_default();
    let mut config = moq_tokio::listen::Config::default();
    config.bind = Some(moq_tokio::listen::Bind::Addr(
        "[::]:0".parse().expect("valid listener bind"),
    ));
    config.tls.generate = vec!["moq-cast-desktop".into()];
    config.init(moq_tokio::quic::Config::default())
}

pub(crate) fn admit(
    request: moq_tokio::server::Request,
    credential: &str,
    invites: Option<&crate::nearby_invite::Listener>,
    publish: &moq_net::origin::Producer,
    receive: &moq_net::origin::Producer,
    sharing: Option<&crate::nearby_quality::link::sharing::Sharing>,
) -> Option<crate::nearby_invite::Admitted> {
    let mesh = authorized(request.path(), credential);
    crate::nearby_invite::Admitted::new(request, mesh, invites, publish, receive, sharing)
}

#[cfg(test)]
pub(crate) async fn accept(
    request: moq_tokio::server::Request,
    credential: &str,
    publish_origin: &moq_net::origin::Producer,
    receive_origin: moq_net::origin::Producer,
) -> Result<moq_net::Session, AcceptError> {
    let request = admit(
        request,
        credential,
        None,
        publish_origin,
        &receive_origin,
        None,
    )
    .ok_or(AcceptError::Unauthorized)?;
    Ok(request.accept().await?)
}
