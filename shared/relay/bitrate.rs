//! Choose the uplink once, before opening the audio and video tracks of a share.

use super::PublishTarget;
use crate::video_format::VideoFormat;
use moq_net::bandwidth::Allocator;

impl PublishTarget {
    pub(crate) fn nearby(origin: moq_net::origin::Producer) -> Self {
        // A single Nearby broadcast can feed independent inbound and outbound sessions.
        Self {
            origin,
            uplink: None,
            monitor: None,
        }
    }

    pub(crate) fn video_bandwidth(&self, format: VideoFormat) -> Option<Allocator> {
        let uplink = self.uplink.as_ref()?;
        let enabled = std::env::var_os("MOQCAST_RELAY_ADAPTIVE_BITRATE");
        let bandwidth = adaptive_uplink(uplink, format, enabled.as_deref());
        tracing::info!(adaptive = bandwidth.is_some(), "relay video rate control");
        bandwidth
    }
}

fn adaptive_uplink(
    uplink: &Allocator,
    format: VideoFormat,
    enabled: Option<&std::ffi::OsStr>,
) -> Option<Allocator> {
    (format == VideoFormat::H264 && enabled == Some("1".as_ref())).then(|| uplink.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use moq_net::bandwidth::{Producer, Rate};

    #[test]
    fn only_an_opted_in_h264_relay_share_follows_the_uplink() {
        let estimate = Producer::new();
        let uplink = Allocator::new(estimate.consume());
        let on = Some("1".as_ref());
        assert!(adaptive_uplink(&uplink, VideoFormat::H264, None).is_none());
        assert!(adaptive_uplink(&uplink, VideoFormat::H264, Some("0".as_ref())).is_none());
        for format in VideoFormat::FORMATS {
            assert_eq!(
                adaptive_uplink(&uplink, *format, on).is_some(),
                *format == VideoFormat::H264
            );
        }
        let (origin, _driver) = moq_net::origin::Producer::new(Default::default());
        assert!(
            PublishTarget::nearby(origin)
                .video_bandwidth(VideoFormat::H264)
                .is_none()
        );
        assert!(!estimate.demand().wanted());
    }

    #[test]
    fn audio_and_video_share_one_budget_only_while_subscribed() {
        let estimate = Producer::new();
        let link = Allocator::new(estimate.consume());
        let budget = adaptive_uplink(&link, VideoFormat::H264, Some("1".as_ref())).unwrap();
        let broadcast = moq_net::broadcast::Info::new().produce();
        let video = broadcast
            .create_track("video", moq_net::track::Info::default().with_priority(60))
            .unwrap();
        let audio = broadcast
            .create_track("audio", moq_net::track::Info::default().with_priority(80))
            .unwrap();
        let _viewer = video.subscribe(None);
        let bps = Rate::from_bps;
        let video_claim = budget.reserve(&video.demand(), bps(4_000_000));
        assert_eq!(video_claim.rate(), None);
        estimate.set(Some(bps(2_000_000))).unwrap();
        let audio_claim = link.reserve(&audio.demand(), bps(96_000));
        assert_eq!(video_claim.rate(), Some(bps(2_000_000)));
        let listener = audio.subscribe(None);
        assert_eq!(video_claim.rate(), Some(bps(1_904_000)));
        // Even a very small budget should go to the higher-priority track first.
        estimate.set(Some(bps(80_000))).unwrap();
        assert_eq!(audio_claim.rate(), Some(bps(80_000)));
        assert_eq!(video_claim.rate(), Some(bps(0)));
        estimate.set(Some(bps(2_000_000))).unwrap();
        drop(listener);
        assert_eq!(video_claim.rate(), Some(bps(2_000_000)));
        let _listener = audio.subscribe(None);
        assert_eq!(video_claim.rate(), Some(bps(1_904_000)));
        drop(audio_claim);
        assert_eq!(video_claim.rate(), Some(bps(2_000_000)));
        estimate.set(None).unwrap();
        assert_eq!(video_claim.rate(), None);
        drop(video_claim);
        assert!(!estimate.demand().wanted());
    }
}
