//! Validate the selected source or announced track before dispatching to the media owner.
use super::{IntentSnapshot, IntentSource, MoqCastApp, Page, RelayGeneration};
use crate::{relay, video_format::ShareVideo};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Destination {
    Nearby,
    Relay(RelayGeneration, relay::PublishPrefix, u64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum MediaIntent {
    Share {
        destination: Destination,
        source: IntentSource,
        audio: bool,
        video: ShareVideo,
    },
    WatchNearby {
        peer: String,
        path: String,
        revision: u64,
    },
    WatchRelay(relay::Selection),
}

impl MoqCastApp {
    pub(super) fn share_intent(&self, state: &IntentSnapshot) -> Option<MediaIntent> {
        if !state.access().media_idle {
            return None;
        }
        let destination = match self.page {
            Page::RelayShare
                if state.relay.lifecycle.phase() == relay::Phase::Connected
                    && self.relay_ui.publish_pending.is_none()
                    && self.relay_ui.watch_pending.is_none() =>
            {
                Destination::Relay(
                    state.relay.lifecycle.generation(),
                    relay::PublishPrefix::parse(&self.relay_ui.prefix)?,
                    state.relay.publish_request,
                )
            }
            Page::ScreenShare if state.access().publish() && !self.nearby_pending() => {
                Destination::Nearby
            }
            _ => return None,
        };
        let (source, audio) = self.intent_source(state)?;
        Some(MediaIntent::Share {
            destination,
            source,
            audio,
            video: self.format.video(self.page == Page::ScreenShare),
        })
    }

    pub(super) fn nearby_watch_intent(
        &self,
        state: &IntentSnapshot,
        peer: String,
        path: String,
    ) -> Option<MediaIntent> {
        Some(MediaIntent::WatchNearby {
            revision: state.remote_screens.get(&path)?.revision,
            peer,
            path,
        })
    }

    pub(super) fn intent_valid(&self, intent: &MediaIntent, state: &IntentSnapshot) -> bool {
        match intent {
            MediaIntent::Share { .. } => self.share_intent(state).as_ref() == Some(intent),
            MediaIntent::WatchRelay(selection) => {
                self.page == Page::Relay
                    && state.access().media_idle
                    && self.relay_ui.publish_pending.is_none()
                    && self.relay_ui.watch_pending.is_none()
                    && state.relay.contains(selection)
            }
            MediaIntent::WatchNearby {
                peer,
                path,
                revision,
            } => {
                self.page == Page::Nearby
                    && !self.nearby_pending()
                    && state
                        .remote_screens
                        .get(path)
                        .is_some_and(|screen| screen.revision == *revision)
                    && self.can_watch_target(state, peer, path)
            }
        }
    }
}
