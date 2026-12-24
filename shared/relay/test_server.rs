//! Isolated pinned SDK listener for native transport/owner tests.
use std::{io, net::SocketAddr};
use tokio::net::TcpListener;

pub(crate) struct Server {
    listener: tokio::task::JoinHandle<()>,
    disconnect: tokio::sync::watch::Sender<u64>,
}

impl Server {
    pub(crate) fn close_connections(&self) {
        self.disconnect.send_modify(|epoch| *epoch += 1);
    }
    pub(crate) fn abort(self) {
        self.listener.abort();
    }
}

pub(crate) async fn listen() -> (SocketAddr, String, Server) {
    listen_with_versions(Vec::new()).await
}

pub(super) async fn bind(
    versions: Vec<moq_net::Version>,
) -> (SocketAddr, String, moq_tokio::Listener) {
    moq_tokio::crypto::install_default();
    let mut config = moq_tokio::listen::Config::default();
    config.bind = Some(moq_tokio::listen::Bind::Addr(
        "127.0.0.1:0".parse().unwrap(),
    ));
    config.version = versions;
    config.tls.generate = vec!["localhost".into()];
    let server = config.init(moq_tokio::quic::Config::default()).unwrap();
    let address = server.local_addr().unwrap();
    let pin = server.certificates().fingerprints()[0].clone();
    let listener = server.listen().await.unwrap();
    (address, pin, listener)
}

pub(crate) async fn listen_with_versions(
    versions: Vec<moq_net::Version>,
) -> (SocketAddr, String, Server) {
    let (address, pin, listener) = bind(versions).await;
    (address, pin, serve(listener))
}

pub(super) async fn listen_with_http(
    mut bind_http: impl AsyncFnMut(SocketAddr) -> io::Result<TcpListener>,
) -> Result<(TcpListener, String, Server), (SocketAddr, io::Error)> {
    // QUIC reserves a UDP port, but HTTP needs the same number on TCP.
    // An exclusive TCP binding on Windows can report WSAEACCES instead of AddrInUse.
    let mut retries = 3;
    loop {
        let (addr, pin, listener) = bind(Vec::new()).await;
        match bind_http(addr).await {
            Ok(http) => return Ok((http, pin, serve(listener))),
            Err(error) => {
                listener.close().await;
                let conflict = error.kind() == io::ErrorKind::AddrInUse
                    || (cfg!(windows) && error.raw_os_error() == Some(10013));
                if !conflict || retries == 0 {
                    return Err((addr, error));
                }
                retries -= 1;
            }
        }
    }
}

fn serve(mut listener: moq_tokio::Listener) -> Server {
    // Only the relay forwards announcements between sessions.
    let mut routes = moq_net::origin::Config::default();
    routes.proxy = true;
    let origin = moq_tokio::origin::spawn_config(routes);
    let (disconnect, _) = tokio::sync::watch::channel(0);
    let close = disconnect.clone();
    let server = tokio::spawn(async move {
        let mut sessions = tokio::task::JoinSet::new();
        while let Ok(request) = listener.accept().await {
            let origin = origin.clone();
            let mut ended = close.subscribe();
            sessions.spawn(async move {
                if let Ok(session) = request
                    .with_publisher(&origin)
                    .with_subscriber(origin.clone())
                    .ok()
                    .await
                {
                    tokio::select! {
                        _ = session.closed() => {}
                        _ = ended.changed() => { let _ = session.close().await; }
                    }
                }
            });
        }
    });
    Server {
        listener: server,
        disconnect,
    }
}
