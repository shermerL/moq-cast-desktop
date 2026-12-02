//! Messages passed from the WASAPI worker to the audio publisher.

use super::{AudioIssue, MixFormat};
use tokio::sync::mpsc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FailureKind {
    NoDefaultOutput,
    DefaultOutputChanged,
    DeviceInvalidated,
    UnsupportedMixFormat,
    Backend,
}

impl FailureKind {
    pub(super) fn recovery_issue(self) -> Option<AudioIssue> {
        match self {
            Self::NoDefaultOutput => Some(AudioIssue::NoDefaultOutput),
            Self::DefaultOutputChanged => Some(AudioIssue::DefaultOutputChanged),
            Self::DeviceInvalidated => Some(AudioIssue::DeviceInvalidated),
            Self::UnsupportedMixFormat | Self::Backend => None,
        }
    }

    pub(super) fn issue(self) -> AudioIssue {
        match self {
            Self::NoDefaultOutput => AudioIssue::NoDefaultOutput,
            Self::DefaultOutputChanged => AudioIssue::DefaultOutputChanged,
            Self::DeviceInvalidated => AudioIssue::DeviceInvalidated,
            Self::UnsupportedMixFormat => AudioIssue::UnsupportedMixFormat,
            Self::Backend => AudioIssue::CaptureBackend,
        }
    }
}

#[derive(Debug)]
pub(super) struct Failure {
    pub(super) kind: FailureKind,
    pub(super) detail: String,
}

pub(super) struct CapturedPacket {
    pub(super) timestamp_us: u64,
    pub(super) samples: Vec<f32>,
    pub(super) silent: bool,
    pub(super) discontinuity: bool,
}

pub(super) enum CaptureEvent {
    Ready(MixFormat),
    Packet(CapturedPacket),
    Stopped(FailureKind),
}

impl Failure {
    pub(super) fn notify(
        self,
        sender: &mpsc::Sender<CaptureEvent>,
        publication: &tracing::Span,
        generation: u64,
    ) {
        // The publisher may already be stopping or the packet queue may be full.
        tracing::warn!(
            target: "moqcast_windows::audio",
            parent: publication,
            stage = "audio-capture",
            reason = ?self.kind,
            detail = %self.detail,
            generation,
            "WASAPI loopback stopped"
        );
        let _ = sender.try_send(CaptureEvent::Stopped(self.kind));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use moqcast_diagnostics::{
        BuildInfo, Config, LogLevel,
        media::{Session, Source},
    };

    #[test]
    fn terminal_failure_is_logged_once_independently_of_notification_delivery() {
        // The product diagnostics subscriber is process-wide.
        const CHILD: &str = "MOQCAST_TEST_WASAPI_FAILURE";
        if std::env::var_os(CHILD).is_none() {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "audio::capture_event::tests::terminal_failure_is_logged_once_independently_of_notification_delivery", "--nocapture"])
                .env(CHILD, "1")
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        let diagnostics = moqcast_diagnostics::init(
            Config::without_file(BuildInfo::new("test"), "memory-only test")
                .with_private_location_redaction()
                .with_stderr(false),
        );

        for (i, state) in ["closed", "full", "unread", "received"]
            .into_iter()
            .enumerate()
        {
            let generation = 41 + i as u64;
            let session = Session::publish(generation, Source::Window, false);
            let publication = session.capture_span();
            let (sender, mut receiver) = mpsc::channel(1);
            match state {
                "closed" => receiver.close(),
                "full" => {
                    let packet = CapturedPacket {
                        timestamp_us: 0,
                        samples: Vec::new(),
                        silent: true,
                        discontinuity: false,
                    };
                    sender.try_send(CaptureEvent::Packet(packet)).unwrap();
                }
                _ => {}
            }
            std::thread::spawn(move || {
                Failure {
                    kind: FailureKind::DeviceInvalidated,
                    detail: "synthetic endpoint invalidated".into(),
                }
                .notify(&sender, &publication, generation);
            })
            .join()
            .unwrap();
            match state {
                "closed" => assert!(receiver.try_recv().is_err()),
                "full" => assert!(matches!(receiver.try_recv(), Ok(CaptureEvent::Packet(_)))),
                "received" => assert!(matches!(receiver.try_recv(), Ok(CaptureEvent::Stopped(_)))),
                "unread" => assert_eq!(receiver.len(), 1),
                _ => unreachable!(),
            }
            drop(receiver);
            session.stopped();
        }

        let snapshot = diagnostics.handle().snapshot();
        let warnings: Vec<_> = snapshot
            .entries()
            .iter()
            .filter(|entry| entry.event().contains("WASAPI loopback stopped"))
            .collect();
        assert_eq!(warnings.len(), 4, "{warnings:?}");
        for (generation, warning) in (41..45).zip(warnings) {
            assert_eq!(warning.level(), LogLevel::Warn);
            assert_eq!(warning.target(), "moqcast_windows::audio");
            for field in [
                "stage=audio-capture",
                "reason=DeviceInvalidated",
                "detail=synthetic endpoint invalidated",
                &format!("generation={generation}"),
            ] {
                assert!(warning.event().contains(field), "{warning:?}");
            }
        }
    }
}
