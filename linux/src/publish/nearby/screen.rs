//! Linux keeps the same X11 display or Portal selection across demand changes.

use super::{Control, Format, Source, Video};
use anyhow::Result;
use moq_mux::catalog;
use moq_net::origin;
use moq_video::{Frame, Size, capture, encode};
use tokio::sync::watch;

struct Screen {
    config: capture::Config,
    stream: Option<capture::Stream>,
    cleanup: Option<capture::cleanup::Owner>,
}

impl Source for Screen {
    async fn open(&mut self) -> Result<Format> {
        debug_assert!(self.stream.is_none() && self.cleanup.is_none());
        // Keep ownership outside open(). A cancelled portal prompt can still
        // deliver a grant whose close the parent must await before reopening.
        let cleanup = self.cleanup.insert(capture::cleanup::Owner::default());
        let mut config = self.config.clone();
        config.cleanup = Some(cleanup.handle());
        let stream = self.stream.insert(capture::open(&config).await?);
        Ok(Format::new(
            Size::new(stream.width(), stream.height()),
            stream.color(),
        ))
    }

    async fn read(&mut self) -> Result<Option<Frame>> {
        Ok(self.stream.as_mut().expect("screen is open").read().await?)
    }

    async fn release(&mut self) -> Result<()> {
        drop(self.stream.take());
        if let Some(cleanup) = self.cleanup.take() {
            cleanup.finish().await.map_err(anyhow::Error::msg)?;
        }
        Ok(())
    }
}

pub(in crate::publish) async fn run(
    route: &origin::Route,
    catalog: &catalog::Producer,
    limit: (u32, u32),
    config: capture::Config,
    control: Control,
    cancelled: watch::Receiver<bool>,
) -> Result<()> {
    let video = Video {
        route,
        catalog,
        limit,
        main_backend: encode::Backend::Auto,
        // Preserve main Auto (NVENC / OpenH264). Never spend a second CPU
        // encoder on the optional track when hardware is busy or unavailable.
        lower_backend: encode::Backend::Hardware,
    };
    let mut screen = Screen {
        config,
        stream: None,
        cleanup: None,
    };
    video.run(&mut screen, control, cancelled).await
}
