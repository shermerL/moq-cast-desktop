//! Project measured cells into the shared native controls.
use super::{Check, Interruption, Outcome};
use crate::video_format::VideoFormat;
use moqcast_ui::{PlayerInfoLocale, v2::codecs::*};

pub(crate) fn locale(chinese: bool) -> PlayerInfoLocale {
    if chinese {
        PlayerInfoLocale::Chinese
    } else {
        PlayerInfoLocale::English
    }
}
pub(crate) fn ui_format(f: VideoFormat) -> CodecFormat {
    CodecFormat::from_label(f.label()).expect("canonical format")
}
pub(crate) fn app_format(f: CodecFormat) -> Option<VideoFormat> {
    VideoFormat::FORMATS
        .iter()
        .copied()
        .find(|v| v.label() == f.label())
}
const SPEC: &str = "1920 × 1080 · 30 fps · 8-bit 4:2:0";

impl Check {
    pub(crate) fn selectable(&self) -> Vec<CodecFormat> {
        VideoFormat::FORMATS
            .iter()
            .enumerate()
            .filter(|(i, _)| {
                let c = &self.cells[i * 2];
                !matches!(c.last, Some(Outcome::Unavailable(_))) || c.stale
            })
            .map(|(_, f)| ui_format(*f))
            .collect()
    }

    pub(crate) fn view<'a>(
        &'a self,
        chinese: bool,
        developer: bool,
        default: VideoFormat,
        selectable: &'a [CodecFormat],
    ) -> CodecCapabilitiesView<'a> {
        let state = if self.running() {
            CodecProbeState::Running(CodecProbeProgress {
                current: CodecCellId {
                    format: CodecFormat::ALL[self.index / 2],
                    direction: if self.index.is_multiple_of(2) {
                        CodecDirection::ShareEncode
                    } else {
                        CodecDirection::WatchDecode
                    },
                },
                completed: self.index as u8,
                total: (VideoFormat::FORMATS.len() * 2) as u8,
            })
        } else if self.cancelled {
            CodecProbeState::Cancelled
        } else if self
            .cells
            .iter()
            .any(|v| v.last.is_some() || v.interrupted.is_some())
        {
            CodecProbeState::Completed
        } else {
            CodecProbeState::Idle
        };
        let rows = std::array::from_fn(|i| CodecRowView {
            format: CodecFormat::ALL[i],
            encode: self.cell(i * 2, chinese, developer),
            decode: self.cell(i * 2 + 1, chinese, developer),
        });
        CodecCapabilitiesView {
            locale: locale(chinese),
            default_format: ui_format(default),
            selectable_formats: selectable,
            target_spec: if chinese {
                "1080p30 · 本机短测"
            } else {
                "1080p30 · short local check"
            },
            target_fps: Some(30),
            probe: state,
            rows,
            session_busy: self.busy,
            developer_mode: developer,
        }
    }
    fn cell(&self, index: usize, chinese: bool, developer: bool) -> CodecCellView<'_> {
        use CodecCapabilityStatus as S;
        let text = |zh, en| if chinese { zh } else { en };
        let c = &self.cells[index];
        let (last, mut details) = match &c.last {
            Some(Outcome::Measured(m)) => (
                if m.passed() {
                    S::Passed
                } else {
                    S::BelowTarget
                },
                CodecDeveloperDetails {
                    backend: Some(&m.backend),
                    profile: Some(&m.profile),
                    frames: Some(m.frames as u32),
                    elapsed_ms: Some(m.elapsed_us / 1000),
                    measured_fps: Some(m.fps() as f32),
                    payload_bytes: Some(m.bytes),
                    bitrate_kbps: Some((m.bitrate() / 1000) as u32),
                    spec: Some(SPEC),
                    ..Default::default()
                },
            ),
            Some(Outcome::Unavailable(reason)) => (
                S::Unavailable,
                CodecDeveloperDetails {
                    detail: Some(reason),
                    ..Default::default()
                },
            ),
            _ => (S::Untested, Default::default()),
        };
        let status = if index / 2 >= VideoFormat::FORMATS.len() {
            S::Unavailable
        } else if self.running() && index == self.index {
            S::Running
        } else if matches!(c.interrupted, Some(Interruption::Busy(_))) {
            S::Busy
        } else if c.interrupted.is_some() {
            S::Incomplete
        } else if c.stale {
            S::Recheck
        } else {
            last
        };
        let reason = match status {
            S::Passed => text(
                "短测出帧并达到 30 fps。",
                "Produced verified frames at 30 fps in this short check.",
            ),
            S::BelowTarget => text(
                "已出帧，本次短测低于目标帧率。",
                "Produced frames below the target rate in this short check.",
            ),
            S::Unavailable => text(
                "本机当前没有可用路径。",
                "No usable local path for this configuration.",
            ),
            S::Busy => text(
                "编码器暂时被占用，请稍后重新检测。",
                "The encoder is busy. Run the check again later.",
            ),
            S::Incomplete => text(
                "本项未完成，可重新检测。",
                "This check did not finish. Run it again.",
            ),
            S::Recheck => text(
                "环境已变化，可重新检测。",
                "The environment changed. Run the check again.",
            ),
            _ => "",
        };
        if let Some(Interruption::Busy(error) | Interruption::Incomplete(error)) = &c.interrupted {
            details.detail = Some(error);
        }
        CodecCellView {
            status,
            spec: SPEC,
            reason,
            last_valid: (last != S::Untested && status != last).then_some(CodecLastValid {
                status: last,
                spec: SPEC,
            }),
            developer: developer.then_some(details),
        }
    }
}
