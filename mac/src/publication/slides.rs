//! A Nearby route owns its catalog and latest snapshot until stopped.
use super::{ActivePublication, AudioStatus, Failure};
use crate::app::SlideSnapshot;
use crate::slide_reader::{TRACK, encode};
use anyhow::{Context, Result};
use hang::catalog::{BinaryConfig, Catalog, Extra, Mode};
use moq_net::{Timestamp, broadcast, frame::Frame, origin, track};
use tokio::sync::{oneshot, watch};

struct Publisher {
    catalog: moq_mux::catalog::Producer<Extra>,
    track: track::Producer,
}

impl Publisher {
    fn new(broadcast: &mut broadcast::Producer) -> Result<Self> {
        let mut catalog = moq_mux::catalog::Producer::new(
            broadcast,
            moq_mux::catalog::Config::default().with_catalog(Catalog::<Extra>::default()),
        )?;
        let mut initial = catalog.modify(None)?;
        initial
            .binary
            .insert(TRACK, BinaryConfig::new(Mode::Snapshot))?;
        // Bindings that only expose extension sections use the same track.
        initial.set_section(
            "moqcast",
            serde_json::json!({"slides":{"version":1,"track":TRACK}}),
        )?;
        let track = broadcast
            .create_track(TRACK, None)
            .context("Slide track already exists")?;
        initial.commit()?;
        Ok(Self { catalog, track })
    }

    fn publish(&self, revision: u64, bytes: Vec<u8>) -> Result<()> {
        self.track
            .append_group(Frame::new(Timestamp::unscaled(revision), bytes))?
            .finish()?;
        Ok(())
    }

    fn finish(mut self) -> Result<()> {
        let _finished = self.track.finish()?;
        self.catalog.finish()?;
        Ok(())
    }
}

struct Show {
    session: [u8; 16],
    revision: u64,
    pages: watch::Receiver<SlideSnapshot>,
}

impl Show {
    async fn update(&mut self, publisher: &Publisher) -> Result<bool> {
        // Coalesce changes during compression. Only one encode can be in flight.
        let revision = self
            .revision
            .checked_add(1)
            .context("Slide sequence exhausted")?;
        let session = self.session;
        loop {
            let snapshot = self.pages.borrow_and_update().clone();
            let packet =
                tokio::task::spawn_blocking(move || encode(&snapshot.render(session, revision)))
                    .await??;
            match self.pages.has_changed() {
                Err(_) => return Ok(false),
                Ok(true) => continue,
                Ok(false) => {
                    publisher.publish(revision, packet)?;
                    self.revision = revision;
                    return Ok(true);
                }
            }
        }
    }

    async fn run(mut self, publisher: Publisher, mut stop: oneshot::Receiver<()>) -> Result<()> {
        loop {
            tokio::select! {
                biased;
                _ = &mut stop => break,
                change = self.pages.changed() => if change.is_err() {break},
            }
            tokio::select! {
                biased;
                _ = &mut stop => break,
                result = self.update(&publisher) => if !result? {break},
            }
        }
        publisher.finish()
    }
}

fn failure(error: anyhow::Error) -> Failure {
    tracing::warn!(%error,"Nearby slide publication failed");
    Failure::pipeline("Could not share this slide with nearby devices.")
}

pub(super) async fn prepare(
    origin: origin::Producer,
    peer: String,
    pages: watch::Receiver<SlideSnapshot>,
) -> Result<Option<ActivePublication>, Failure> {
    let path = super::canonical_path(&peer)?;
    let route = origin
        .route(path.as_str(), origin::RouteOptions::hidden())
        .map_err(|e| failure(e.into()))?;
    let publisher = Publisher::new(&mut route.broadcast().clone()).map_err(failure)?;
    let mut show = Show {
        session: uuid::Uuid::new_v4().into_bytes(),
        revision: 0,
        pages,
    };
    if !show.update(&publisher).await.map_err(failure)? {
        return Ok(None);
    }
    route.announce().map_err(|e| failure(e.into()))?;
    let (stop, stopped) = oneshot::channel();
    Ok(Some(ActivePublication {
        path,
        audio: AudioStatus::Off,
        video: None,
        audio_events: None,
        stop,
        operation: Box::pin(async move {
            let _route = route;
            show.run(publisher, stopped).await.map_err(failure)
        }),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::slide_reader::{Reader, is_presentation};
    use crate::slide_watch::Page;
    use moq_mux::catalog::{CatalogFormat, Consumer, Stream};
    use std::sync::Arc;

    #[tokio::test]
    async fn quiet_broadcast_and_atomic_switches() {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            let mut sender = broadcast::Info::new().produce();
            let publisher = Publisher::new(&mut sender).unwrap();
            let mut fixture = Page::fixture();
            let send = |p: &Page| publisher.publish(p.revision, encode(p).unwrap()).unwrap();
            send(&fixture);
            let sink = sender.consume();
            let mut reader = Consumer::<()>::new(&sink, CatalogFormat::Hang)
                .await
                .unwrap();
            let first = reader.next().await.unwrap().unwrap().value;
            assert!(is_presentation(&first));
            let mut mobile = Consumer::<Extra>::new(&sink, CatalogFormat::Hang)
                .await
                .unwrap();
            let ext = mobile.next().await.unwrap().unwrap().value.ext;
            let slides = &ext.get("moqcast").unwrap()["slides"];
            assert_eq!(slides["version"], 1);
            assert_eq!(slides["track"], TRACK);
            let mut a = Reader::open(&sink).await.unwrap();
            let mut b = Reader::open(&sink).await.unwrap();
            assert_eq!(a.next().await.unwrap().unwrap(), fixture);
            assert_eq!(b.next().await.unwrap().unwrap(), fixture);
            for (number, marked) in [(2, false), (1, true), (1, false)] {
                let p = Arc::get_mut(&mut fixture).unwrap();
                p.number = number;
                p.revision += 1;
                p.annotated = marked.then(|| vec![1; 6]);
                send(p);
                assert_eq!(a.next().await.unwrap().unwrap(), fixture);
            }
            assert_eq!(b.next().await.unwrap().unwrap(), fixture);
            drop(b);
            let mut late = Reader::open(&sink).await.unwrap();
            assert_eq!(late.next().await.unwrap().unwrap(), fixture);
            publisher.finish().unwrap();
            assert!(a.next().await.unwrap().is_none());
        })
        .await
        .unwrap();
    }
}
