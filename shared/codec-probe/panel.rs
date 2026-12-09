//! Project measured cells into the shared native controls.
use super::{Check, Direction, Interruption, Outcome, PATHS_PER_FORMAT, Trial};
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
            .copied()
            .filter(|f| !self.unavailable(*f, Direction::Share))
            .map(ui_format)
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
                    format: CodecFormat::ALL[self.index / PATHS_PER_FORMAT],
                    direction: if (self.index / 2).is_multiple_of(2) {
                        CodecDirection::ShareEncode
                    } else {
                        CodecDirection::WatchDecode
                    },
                },
                completed: self.index as u8,
                total: (VideoFormat::FORMATS.len() * PATHS_PER_FORMAT) as u8,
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
        let path_start = index * 2;
        let (hardware, hw_last) = self.path_view(path_start, chinese);
        let (software, sw_last) = self.path_view(path_start + 1, chinese);
        // A working tier makes the format usable. Otherwise incomplete/unknown paths take
        // precedence over "unavailable" so a partial run never turns into a false negative.
        let priority = |s| match s {
            S::Running => 8,
            S::Passed => 7,
            S::BelowTarget => 6,
            S::Busy => 5,
            S::Recheck => 4,
            S::Incomplete => 3,
            S::Untested => 2,
            S::Unavailable => 1,
        };
        let (active, last) = if priority(software.status) > priority(hardware.status) {
            (software, sw_last)
        } else {
            (hardware, hw_last)
        };
        let status = active.status;
        let reason = match status {
            S::Passed => text(
                "短测出帧并达到 30 fps。",
                "Produced verified frames at 30 fps in this short check.",
            ),
            S::BelowTarget => text(
                "已出帧，本次短测低于目标帧率。",
                "Produced verified frames below the target rate.",
            ),
            S::Unavailable => text("两种路径均不可用。", "Neither path is available."),
            S::Busy => text("编解码器暂时被占用。", "The codec is temporarily busy."),
            S::Incomplete => text("本项结果尚未确认。", "This check has no confirmed result."),
            S::Recheck => text(
                "显示上次检测结果，可重新检测。",
                "Showing a previous result. Run the check to verify it.",
            ),
            _ => "",
        };
        CodecCellView {
            status,
            reason,
            spec: SPEC,
            last_valid: (matches!(last, S::Passed | S::BelowTarget | S::Unavailable)
                && last != status)
                .then_some(CodecLastValid {
                    status: last,
                    spec: SPEC,
                }),
            developer: None,
            paths: developer.then_some([hardware, software]),
        }
    }

    fn path_view(&self, index: usize, chinese: bool) -> (CodecPathView<'_>, CodecCapabilityStatus) {
        use CodecCapabilityStatus as S;
        let c = &self.cells[index];
        let trial = Trial::at(index);
        let (last, mut developer) = match &c.last {
            Some(result @ (Outcome::Measured(m) | Outcome::Unverified(m))) => {
                let verified = matches!(result, Outcome::Measured(_));
                let status = if !verified {
                    S::Incomplete
                } else if m.passed() {
                    S::Passed
                } else {
                    S::BelowTarget
                };
                (
                    status,
                    CodecDeveloperDetails {
                        backend: Some(&m.backend),
                        execution: Some(
                            m.execution.map(|path| path.label()).unwrap_or(if chinese {
                                "未确认"
                            } else {
                                "Unconfirmed"
                            }),
                        ),
                        adapter: m.device.as_ref().map(|device| device.id.as_str()),
                        driver: m
                            .device
                            .as_ref()
                            .and_then(|device| device.driver.as_deref()),
                        profile: Some(&m.profile),
                        frames: Some(m.frames as u32),
                        elapsed_ms: Some(m.elapsed_us / 1000),
                        measured_fps: Some(m.fps() as f32),
                        payload_bytes: Some(m.bytes),
                        bitrate_kbps: u32::try_from(m.bitrate() / 1000).ok(),
                        spec: Some(SPEC),
                        ..Default::default()
                    },
                )
            }
            Some(Outcome::Unavailable(reason)) => (
                S::Unavailable,
                CodecDeveloperDetails {
                    detail: Some(reason),
                    ..Default::default()
                },
            ),
            Some(Outcome::NotIntegrated) => (
                S::Unavailable,
                CodecDeveloperDetails {
                    detail: Some(if chinese {
                        "当前版本未接入"
                    } else {
                        "Not integrated in this build"
                    }),
                    ..Default::default()
                },
            ),
            _ => (S::Untested, Default::default()),
        };
        let status = if trial.is_none() {
            developer.detail = Some(if chinese {
                "当前版本未接入"
            } else {
                "Not integrated in this build"
            });
            S::Unavailable
        } else if self.running() && index == self.index {
            S::Running
        } else if let Some(Interruption::Busy(error)) = &c.interrupted {
            developer.detail = Some(error);
            S::Busy
        } else if let Some(Interruption::Incomplete(error)) = &c.interrupted {
            developer.detail = Some(error);
            S::Incomplete
        } else if c.stale || c.device_unconfirmed {
            S::Recheck
        } else {
            last
        };
        (CodecPathView { status, developer }, last)
    }
}
