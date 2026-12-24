//! Sampling the local catalog neither subscribes to media nor counts each viewer.
use moq_mux::catalog::Producer;
use moqcast_diagnostics::media::PayloadTrack;

fn only(mut keys: impl Iterator<Item = String>) -> Option<String> {
    let key = keys.next()?;
    keys.next().is_none().then_some(key)
}

pub(super) fn bind_video(track: &mut PayloadTrack, catalog: &Producer) {
    let catalog = catalog.clone();
    track.live(move || {
        let key = only(
            catalog
                .snapshot()
                .video
                .renditions
                .into_iter()
                .filter_map(|(key, config)| config.enabled.then_some(key)),
        )?;
        Some((key.clone(), catalog.sent(&key)?.bytes))
    });
}

pub(super) fn bind_audio(track: &mut PayloadTrack, catalog: &Producer) {
    let catalog = catalog.clone();
    track.live(move || {
        let key = only(
            catalog
                .snapshot()
                .audio
                .renditions
                .into_iter()
                .filter_map(|(key, config)| config.enabled.then_some(key)),
        )?;
        Some((key.clone(), catalog.sent(&key)?.bytes))
    });
}

// Keep the capture future pinned across state changes. Even a coalesced transition
// back to Live starts a new interval because sent(key) can survive encoder restarts.
pub(super) async fn video<F: Future>(
    mut track: PayloadTrack,
    catalog: &Producer,
    mut publication: moq_video::encode::Publication,
    driver: F,
) -> F::Output {
    let mut driver = std::pin::pin!(driver);
    loop {
        if matches!(
            publication.state().status(),
            moq_video::encode::Status::Live
        ) {
            bind_video(&mut track, catalog);
        } else {
            track.idle();
        }
        tokio::select! {
            biased;
            result = &mut driver => return result,
            change = publication.changed() => if change.is_none() {
                track.idle();
                return driver.await;
            }
        }
    }
}

#[cfg(target_os = "macos")]
pub(super) async fn audio<F: Future>(
    mut track: PayloadTrack,
    catalog: &Producer,
    mut publication: moq_audio::encode::Publication,
    driver: F,
) -> F::Output {
    let mut driver = std::pin::pin!(driver);
    loop {
        if matches!(
            publication.state().status(),
            moq_audio::encode::Status::Live
        ) {
            bind_audio(&mut track, catalog);
        } else {
            track.idle();
        }
        tokio::select! {
            biased;
            result = &mut driver => return result,
            change = publication.changed() => if change.is_none() {
                track.idle();
                return driver.await;
            }
        }
    }
}
