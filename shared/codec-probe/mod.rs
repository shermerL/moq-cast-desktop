//! An isolated, user-triggered codec check. One child owns one native codec session.
use crate::video_format::VideoFormat;
use serde::{Deserialize, Serialize};
use std::{
    io::Read,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use crate::local_codec_media as media;
pub(crate) mod panel;

const FLAG: &str = "--local-codec-check";
const CELL_LIMIT: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Direction {
    Share,
    Watch,
}
impl Direction {
    fn label(self) -> &'static str {
        match self {
            Self::Share => "encode",
            Self::Watch => "decode",
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Measurement {
    pub backend: String,
    pub profile: String,
    pub frames: usize,
    pub elapsed_us: u64,
    pub bytes: u64,
    pub target_bps: Option<u64>,
}
impl Measurement {
    pub(crate) fn new(
        backend: String,
        profile: String,
        frames: usize,
        time: Duration,
        bytes: u64,
        target_bps: Option<u64>,
    ) -> Self {
        Self {
            backend,
            profile,
            frames,
            elapsed_us: time.as_micros().max(1) as u64,
            bytes,
            target_bps,
        }
    }
    fn valid(&self) -> bool {
        self.frames > 0
            && self.frames <= 30
            && self.elapsed_us > 0
            && self.bytes > 0
            && self.bytes.checked_mul(240).is_some()
    }
    pub fn fps(&self) -> f64 {
        self.frames as f64 * 1e6 / self.elapsed_us as f64
    }
    pub fn bitrate(&self) -> u64 {
        self.bytes * 8 * 30 / self.frames as u64
    }
    pub fn passed(&self) -> bool {
        self.fps() >= 30.0
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) enum Outcome {
    Measured(Measurement),
    Unavailable(String),
    Interrupted(Interruption),
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) enum Interruption {
    Busy(String),
    Incomplete(String),
}
pub fn dispatch() -> anyhow::Result<bool> {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new(FLAG)) {
        return Ok(false);
    }
    let format = args
        .next()
        .and_then(|label| {
            VideoFormat::FORMATS
                .iter()
                .copied()
                .find(|f| label == f.label())
        })
        .ok_or_else(|| anyhow::anyhow!("unknown codec"))?;
    let direction = match args.next().and_then(|a| a.into_string().ok()).as_deref() {
        Some("encode") => Direction::Share,
        Some("decode") => Direction::Watch,
        _ => anyhow::bail!("unknown direction"),
    };
    anyhow::ensure!(args.next().is_none(), "unexpected probe argument");
    let outcome = {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()?;
        let _entered = rt.enter();
        media::check(format, direction)
    };

    println!("{}", serde_json::to_string(&outcome)?);
    Ok(true)
}

#[derive(Default, Debug, Serialize, Deserialize)]
pub(crate) struct Cell {
    pub last: Option<Outcome>,
    pub stale: bool,
    #[serde(skip)]
    pub interrupted: Option<Interruption>,
}
#[derive(Default)]
pub(crate) struct Check {
    pub cells: [Cell; 10],
    active: Option<Child>,
    started: Option<Instant>,
    pub index: usize,
    pub cancelled: bool,
    pub busy: bool,
    pub dirty: bool,
    identity: String,
    adapter: String,
}
impl Check {
    const KEY: &'static str = "moqcast.local-codec-check.v1";
    pub fn load(storage: Option<&dyn eframe::Storage>, adapter: String) -> Self {
        let stamp = std::env::current_exe()
            .ok()
            .and_then(|p| p.metadata().ok())
            .and_then(|m| {
                Some((
                    m.len(),
                    m.modified()
                        .ok()?
                        .duration_since(std::time::UNIX_EPOCH)
                        .ok()?
                        .as_nanos(),
                ))
            });
        let identity = format!(
            "{}-{}-{stamp:?}",
            std::env::consts::OS,
            std::env::consts::ARCH
        );
        let mut check = Self::default();
        check.identity = identity;
        check.adapter = adapter;
        if let Some((id, gpu, mut cells)) = storage
            .and_then(|s| s.get_string(Self::KEY))
            .and_then(|v| serde_json::from_str::<(String, String, [Cell; 10])>(&v).ok())
        {
            for (i, cell) in cells.iter_mut().enumerate() {
                if matches!(cell.last.as_ref(),Some(Outcome::Measured(m)) if !m.valid()) {
                    *cell = Cell::default();
                    continue;
                }
                if cell.last.is_some()
                    && (id != check.identity
                        || (gpu != check.adapter
                            && (i < 4 || (cfg!(target_os = "macos") && i % 2 == 1))))
                {
                    cell.stale = true;
                }
            }
            check.cells = cells;
        }
        check
    }
    pub fn save(&self, store: &mut dyn eframe::Storage) {
        if let Ok(v) = serde_json::to_string(&(&self.identity, &self.adapter, &self.cells)) {
            store.set_string(Self::KEY, v);
        }
    }
    pub fn running(&self) -> bool {
        self.active.is_some()
    }
    pub fn start(&mut self) {
        if self.busy || self.running() {
            return;
        }
        self.index = 0;
        self.cancelled = false;
        self.launch();
    }
    fn launch(&mut self) {
        let Some(format) = VideoFormat::FORMATS.get(self.index / 2) else {
            return;
        };
        let direction = if self.index.is_multiple_of(2) {
            Direction::Share
        } else {
            Direction::Watch
        };
        let opened = std::env::current_exe().and_then(|exe| {
            Command::new(exe)
                .args([FLAG, format.label(), direction.label()])
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .stdout(Stdio::piped())
                .spawn()
        });
        match opened {
            Ok(child) => {
                self.active = Some(child);
                self.started = Some(Instant::now());
                self.cells[self.index].interrupted = None;
            }
            Err(error) => {
                self.cells[self.index].interrupted =
                    Some(Interruption::Incomplete(error.to_string()));
                self.cancelled = true;
            }
        }
    }
    pub fn cancel(&mut self, reason: &str) {
        if self.running() {
            self.reap();
            self.cells[self.index].interrupted = Some(Interruption::Incomplete(reason.to_owned()));
            self.cancelled = true;
        }
        self.started = None;
    }
    fn timeout(&mut self) {
        self.reap();
        self.cells[self.index].interrupted =
            Some(Interruption::Incomplete("Probe timed out".into()));
        self.index += 1;
        self.launch();
    }
    fn reap(&mut self) {
        if let Some(mut child) = self.active.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.started = None;
    }
    pub fn tick(&mut self, busy: bool) {
        self.busy = busy;
        if busy {
            self.cancel("Session in use");
            return;
        }
        let Some(child) = self.active.as_mut() else {
            return;
        };
        match child.try_wait() {
            Ok(Some(_)) => {}
            Ok(None) => {
                if self.started.is_some_and(|t| t.elapsed() >= CELL_LIMIT) {
                    self.timeout();
                }
                return;
            }
            Err(e) => {
                self.cancel(&e.to_string());
                return;
            }
        };
        let mut child = self.active.take().unwrap();
        self.started = None;
        let result = (|| -> anyhow::Result<Outcome> {
            let status = child.wait()?; // try_wait already observed this exit.
            anyhow::ensure!(status.success(), "probe exited with {status}");
            let mut data = Vec::new();
            child
                .stdout
                .take()
                .unwrap()
                .take(65536)
                .read_to_end(&mut data)?;
            Ok(serde_json::from_slice(&data)?)
        })()
        .unwrap_or_else(|e| Outcome::Interrupted(Interruption::Incomplete(e.to_string())));
        match result {
            Outcome::Interrupted(reason) => self.cells[self.index].interrupted = Some(reason),
            valid => {
                self.cells[self.index].last = Some(valid);
                self.cells[self.index].stale = false;
                self.dirty = true;
                self.cells[self.index].interrupted = None;
            }
        }
        self.index += 1;
        self.launch();
    }
}
impl Drop for Check {
    fn drop(&mut self) {
        self.cancel("Closed");
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[test]
    fn timeout_advances_and_cancel_keeps_completed_cells() {
        let mut check = Check::default();
        check.cells[0].last = Some(Outcome::Measured(Measurement {
            backend: "fixture".into(),
            profile: "fixture".into(),
            frames: 8,
            elapsed_us: 200_000,
            bytes: 1024,
            target_bps: None,
        }));
        check.active = Some(Command::new("sleep").arg("30").spawn().unwrap());
        check.started = Some(Instant::now() - CELL_LIMIT);
        check.tick(false);
        assert_eq!(check.index, 1);
        assert!(matches!(
            &check.cells[0].interrupted,
            Some(Interruption::Incomplete(reason)) if reason == "Probe timed out"
        ));
        assert!(check.running());
        assert!(matches!(check.cells[0].last, Some(Outcome::Measured(_))));
        check.tick(true);
        assert!(!check.running() && check.cancelled && check.busy);
        assert_eq!(check.index, 1);
        check.start();
        assert!(!check.running());
    }

    #[test]
    fn transient_encoder_contention_keeps_previous_measurement_and_allows_retest() {
        use moqcast_ui::v2::codecs::CodecCapabilityStatus;
        let mut check = Check::default();
        check.cells[0].last = Some(Outcome::Measured(Measurement::new(
            "fixture".into(),
            "fixture".into(),
            30,
            Duration::from_millis(700),
            1024,
            None,
        )));
        check.cells[0].interrupted = Some(Interruption::Busy("resource unavailable".into()));
        let available = check.selectable();
        let view = check.view(false, false, VideoFormat::H264, &available);
        let encoder = &view.rows[0].encode;
        assert_eq!(encoder.status, CodecCapabilityStatus::Busy);
        assert_eq!(
            encoder.last_valid.as_ref().unwrap().status,
            CodecCapabilityStatus::Passed
        );
        assert!(!view.session_busy);
        check.tick(true);
        let view = check.view(false, false, VideoFormat::H264, &available);
        assert!(view.session_busy);
        assert_eq!(view.rows[0].encode.status, CodecCapabilityStatus::Busy);
        assert_eq!(view.rows[0].decode.status, CodecCapabilityStatus::Untested);
        check.cells[0].interrupted = None;
        let view = check.view(false, false, VideoFormat::H264, &available);
        assert_eq!(view.rows[0].encode.status, CodecCapabilityStatus::Passed);
        let stored = serde_json::to_string(&check.cells[0]).unwrap();
        let restored: Cell = serde_json::from_str(&stored).unwrap();
        assert!(restored.interrupted.is_none());
        assert!(matches!(restored.last, Some(Outcome::Measured(_))));
    }

    #[test]
    fn invalid_metrics_and_short_bitrate_burst() {
        let mut m = Measurement {
            backend: "fixture".into(),
            profile: "fixture".into(),
            frames: 30,
            elapsed_us: 900_000,
            bytes: 900_000,
            target_bps: Some(4_000_000),
        };
        assert!(m.valid() && m.passed());
        assert!(m.bitrate() > m.target_bps.unwrap());
        m.frames = 0;
        assert!(!m.valid());
        m.frames = 8;
        m.elapsed_us = 0;
        assert!(!m.valid());
    }
}
