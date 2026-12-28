//! QUIC listener construction and inbound peer authorization.

use thiserror::Error;

use super::security::authorized;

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

pub(crate) fn authorized_request(request: &moq_tokio::server::Request, credential: &str) -> bool {
    authorized(request.path(), credential)
}

#[cfg(test)]
pub(crate) async fn accept(
    request: moq_tokio::server::Request,
    credential: &str,
    publish_origin: &moq_net::origin::Producer,
    receive_origin: moq_net::origin::Producer,
) -> Result<moq_net::Session, AcceptError> {
    accept_with_sharing(request, credential, publish_origin, receive_origin, None).await
}

pub(crate) async fn accept_with_sharing(
    request: moq_tokio::server::Request,
    credential: &str,
    publish_origin: &moq_net::origin::Producer,
    receive_origin: moq_net::origin::Producer,
    sharing: Option<&crate::nearby_quality::link::sharing::Sharing>,
) -> Result<moq_net::Session, AcceptError> {
    if !authorized_request(&request, credential) {
        request.reject(moq_net::SessionError::Unauthorized);
        return Err(AcceptError::Unauthorized);
    }

    Ok(
        super::transport::Screens::new(publish_origin, &receive_origin)?
            .accept(request, sharing)
            .await?,
    )
}
