//! The primary and optional encoder share one selected source on every platform.

use super::{Format, Sharing, Source, Video};
use anyhow::Result;
use moq_mux::catalog;
use moq_net::origin;
use moq_video::{Frame, Size, capture, encode};
use tokio::sync::watch;

struct Screen {
    config: capture::Config,
    stream: Option<capture::Stream>,
    #[cfg(target_os = "linux")]
    cleanup: Option<capture::cleanup::Owner>,
}

impl Source for Screen {
    async fn open(&mut self) -> Result<Format> {
        debug_assert!(self.stream.is_none());
        #[cfg(target_os = "linux")]
        let config = {
            // A cancelled portal open can still return a grant to close.
            debug_assert!(self.cleanup.is_none());
            let cleanup = self.cleanup.insert(capture::cleanup::Owner::default());
            let mut config = self.config.clone();
            config.cleanup = Some(cleanup.handle());
            config
        };
        #[cfg(not(target_os = "linux"))]
        let config = self.config.clone();
        let stream = self.stream.insert(capture::open(&config).await?);
        Ok(Format::new(
            Size::new(stream.width(), stream.height()),
            stream.color(),
        ))
    }

    async fn read(&mut self) -> Result<Option<Frame>> {
        Ok(self.stream.as_mut().expect("screen is open").read().await?)
    }

    async fn release(&mut self) -> Result<(), String> {
        drop(self.stream.take());
        #[cfg(target_os = "linux")]
        if let Some(cleanup) = self.cleanup.take() {
            cleanup.finish().await?;
        }
        Ok(())
    }
}

pub(crate) async fn run(
    route: &origin::Route,
    catalog: &catalog::Producer,
    config: capture::Config,
    main_backend: encode::Backend,
    sharing: Sharing,
    cancelled: watch::Receiver<bool>,
) -> Result<()> {
    let video = Video {
        route,
        catalog,
        limit: (1920, 1080),
        main_backend,
        // Do not spend a second software encoder on the optional track.
        lower_backend: encode::Backend::Hardware,
    };
    let mut screen = Screen {
        config,
        stream: None,
        #[cfg(target_os = "linux")]
        cleanup: None,
    };
    video.share(&mut screen, sharing, cancelled).await
}

#[cfg(not(target_os = "linux"))]
pub(crate) async fn run_until(
    route: &origin::Route,
    catalog: &catalog::Producer,
    options: encode::Capture,
    sharing: Sharing,
    mut stopped: tokio::sync::oneshot::Receiver<()>,
) -> Result<()> {
    let (stop, cancelled) = watch::channel(false);
    let video = run(
        route,
        catalog,
        options.capture,
        options.backend,
        sharing,
        cancelled,
    );
    tokio::pin!(video);
    tokio::select! {
        biased;
        _ = &mut stopped => {
            stop.send_replace(true);
            video.await
        }
        result = &mut video => result,
    }
}
