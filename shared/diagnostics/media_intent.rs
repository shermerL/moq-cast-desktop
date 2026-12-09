//! A clicked media action may wait for a developer capability check. Revalidate the
//! original source or announcement before sending it to the platform's media owner.
use super::{IntentSnapshot, IntentSource, Locale, MoqCastApp, Page, RelayGeneration};
use crate::{relay, video_format::VideoFormat};
use eframe::egui;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Destination {
    Nearby(Option<String>, u64),
    Relay(RelayGeneration, relay::PublishPrefix, u64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum MediaIntent {
    Share {
        destination: Destination,
        source: IntentSource,
        audio: bool,
        format: VideoFormat,
    },
    WatchNearby {
        peer: String,
        path: String,
        session: (Option<String>, u64),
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
                let (id, epoch) = Self::nearby_session(state, None);
                Destination::Nearby(id, epoch)
            }
            _ => return None,
        };
        let (source, audio) = self.intent_source(state)?;
        Some(MediaIntent::Share {
            destination,
            source,
            audio,
            format: self.format.selected(),
        })
    }

    pub(super) fn nearby_watch_intent(
        &self,
        state: &IntentSnapshot,
        peer: String,
        path: String,
    ) -> Option<MediaIntent> {
        Some(MediaIntent::WatchNearby {
            session: Self::nearby_session(state, Some(&peer)),
            revision: state.remote_screens.get(&path)?.revision,
            peer,
            path,
        })
    }

    pub(super) fn offer_media(&mut self, intent: MediaIntent) -> Option<MediaIntent> {
        let missing = self.developer_mode
            && match &intent {
                MediaIntent::Share { format, .. } => self.format.needs_share_check(*format),
                // Both announcement directories expose paths before subscribing to the catalog.
                MediaIntent::WatchNearby { .. } | MediaIntent::WatchRelay(_) => {
                    self.format.needs_watch_check(None)
                }
            };
        self.first_use.offer(intent, missing)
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
                session,
                revision,
            } => {
                self.page == Page::Nearby
                    && !self.nearby_pending()
                    && Self::nearby_session(state, Some(peer)) == *session
                    && state
                        .remote_screens
                        .get(path)
                        .is_some_and(|screen| screen.revision == *revision)
                    && self.can_watch_target(state, peer, path)
            }
        }
    }

    pub(super) fn poll_media(&mut self, ctx: &egui::Context, valid: bool) -> Option<MediaIntent> {
        self.first_use.poll(
            ctx,
            self.locale == Locale::Chinese,
            self.developer_mode,
            &mut self.format.check,
            |_| valid,
        )
    }
}
