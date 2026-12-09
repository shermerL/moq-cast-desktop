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
const BASELINE: &str = "1920x1080@30/8-bit/4:2:0";
const PATHS_PER_FORMAT: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Execution {
    Hardware,
    Software,
}

impl Execution {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Hardware => "hardware",
            Self::Software => "software",
        }
    }
}

struct Trial {
    format: VideoFormat,
    direction: Direction,
    execution: Execution,
}

impl Trial {
    fn at(index: usize) -> Option<Self> {
        Some(Self {
            format: *VideoFormat::FORMATS.get(index / PATHS_PER_FORMAT)?,
            direction: if (index / 2).is_multiple_of(2) {
                Direction::Share
            } else {
                Direction::Watch
            },
            execution: if index.is_multiple_of(2) {
                Execution::Hardware
            } else {
                Execution::Software
            },
        })
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct DeviceIdentity {
    pub id: String,
    pub driver: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Measurement {
    pub backend: String,
    #[serde(default)]
    pub execution: Option<Execution>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<DeviceIdentity>,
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
            execution: None,
            device: None,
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
    NotIntegrated,
    Unverified(Measurement),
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
    // A two-argument invocation keeps the original, automatic single-cell diagnostic command.
    let execution = match args.next().as_deref() {
        None => None,
        Some(arg) if arg == std::ffi::OsStr::new("hardware") => Some(Execution::Hardware),
        Some(arg) if arg == std::ffi::OsStr::new("software") => Some(Execution::Software),
        _ => anyhow::bail!("unknown execution class"),
    };
    anyhow::ensure!(args.next().is_none(), "unexpected probe argument");
    let outcome = {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()?;
        let _entered = rt.enter();
        media::check(format, direction, execution)
    };

    println!("{}", serde_json::to_string(&outcome)?);
    Ok(true)
}

#[derive(Clone, Default, Debug, Serialize, Deserialize)]
struct Cell {
    last: Option<Outcome>,
    stale: bool,
    /// Revalidated on every load. Historical measurements remain useful as first-use receipts.
    #[serde(skip)]
    device_unconfirmed: bool,
    #[serde(skip)]
    interrupted: Option<Interruption>,
}
impl Cell {
    fn negative(&self) -> bool {
        matches!(
            self.last,
            Some(Outcome::Unavailable(_) | Outcome::NotIntegrated)
        )
    }

    fn result_valid(outcome: &Outcome, index: usize) -> bool {
        let Some(trial) = Trial::at(index) else {
            return false;
        };
        match outcome {
            Outcome::Measured(m) | Outcome::Unverified(m) => {
                let expected_frames = if trial.direction == Direction::Share {
                    30
                } else {
                    8
                };
                let codec = m.profile.split('.').next().unwrap_or("");
                let format_matches = match trial.format {
                    VideoFormat::H264 => matches!(codec, "avc1" | "avc3"),
                    VideoFormat::H265 => matches!(codec, "hev1" | "hvc1"),
                    #[cfg(feature = "software-codecs")]
                    VideoFormat::Av1 => codec == "av01",
                    #[cfg(feature = "software-codecs")]
                    VideoFormat::Vp8 => codec == "vp8" || codec == "vp08",
                    #[cfg(feature = "software-codecs")]
                    VideoFormat::Vp9 => codec == "vp09",
                };
                m.valid()
                    && m.frames == expected_frames
                    && format_matches
                    && !m.backend.is_empty()
                    && !matches!(
                        (m.backend.as_str(), m.execution),
                        (
                            "libaom" | "libvpx" | "vpx" | "openh264",
                            Some(Execution::Hardware)
                        ) | ("nvenc" | "nvdec" | "vaapi", Some(Execution::Software))
                    )
                    && match outcome {
                        Outcome::Measured(_) => m.execution == Some(trial.execution),
                        _ => m.execution != Some(trial.execution),
                    }
            }
            Outcome::NotIntegrated => true,
            Outcome::Unavailable(reason) => !reason.is_empty(),
            Outcome::Interrupted(_) => false,
        }
    }

    fn validate(&self, index: usize) -> bool {
        self.last
            .as_ref()
            .is_some_and(|o| Self::result_valid(o, index))
    }
}

#[derive(Default)]
pub(crate) struct Check {
    cells: [Cell; 20],
    active: Option<Child>,
    started: Option<Instant>,
    index: usize,
    cancelled: bool,
    busy: bool,
    pub dirty: bool,
    identity: String,
    adapter: String,
}
impl Check {
    const KEY: &'static str = "moqcast.local-codec-check.v2";
    const LEGACY_KEY: &'static str = "moqcast.local-codec-check.v1";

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
        if let Some(storage) = storage {
            if let Some(raw) = storage.get_string(Self::KEY) {
                check.restore_v2(&raw);
            } else if let Some(raw) = storage.get_string(Self::LEGACY_KEY) {
                check.restore_legacy(&raw);
            }
        }
        check
    }

    fn restore_v2(&mut self, raw: &str) {
        self.restore_v2_with(raw, media::current_device);
    }

    fn restore_v2_with(
        &mut self,
        raw: &str,
        mut lookup: impl FnMut(&str) -> Option<DeviceIdentity>,
    ) {
        #[derive(Deserialize)]
        struct Cache {
            schema_version: u32,
            codec_build: String,
            render_adapter: String,
            spec: String,
            results: Vec<serde_json::Value>,
        }
        if raw.len() > 256 * 1024 {
            return;
        }
        let Ok(cache) = serde_json::from_str::<Cache>(raw) else {
            return;
        };
        if cache.schema_version != 2 || cache.spec != BASELINE {
            return;
        }
        let mut devices = std::collections::HashMap::new();
        for row in cache.results {
            let Some(format) = VideoFormat::FORMATS
                .iter()
                .position(|f| Some(f.label()) == row["codec"].as_str())
            else {
                continue;
            };
            let direction = match row["direction"].as_str() {
                Some("encode") => 0,
                Some("decode") => 1,
                _ => continue,
            };
            for (path, key) in ["hardware", "software"].into_iter().enumerate() {
                let Some(data) = row.get(key) else {
                    continue;
                };
                let Ok(mut cell) = serde_json::from_value::<Cell>(data.clone()) else {
                    continue;
                };
                let index = format * PATHS_PER_FORMAT + direction * 2 + path;
                if cell.validate(index) {
                    cell.stale |= cache.codec_build != self.identity
                        || (path == 0
                            && cache.render_adapter != self.adapter
                            && !matches!(cell.last, Some(Outcome::NotIntegrated)));
                    if path == 0 && !cell.stale {
                        match &cell.last {
                            Some(Outcome::Measured(m) | Outcome::Unverified(m)) => {
                                if let Some(saved) = &m.device {
                                    let actual = devices
                                        .entry(saved.id.clone())
                                        .or_insert_with(|| lookup(&saved.id));
                                    if let Some(current) = actual {
                                        cell.stale = current.id != saved.id
                                            || matches!((&current.driver, &saved.driver), (Some(a), Some(b)) if a != b);
                                        cell.device_unconfirmed =
                                            current.driver.is_none() || saved.driver.is_none();
                                    } else {
                                        // A previously reported media adapter is no longer found.
                                        cell.stale = true;
                                    }
                                } else {
                                    cell.device_unconfirmed = true;
                                }
                            }
                            Some(Outcome::Unavailable(_)) => cell.device_unconfirmed = true,
                            _ => {}
                        }
                    }
                    self.cells[index] = cell;
                }
            }
        }
    }

    fn restore_legacy(&mut self, raw: &str) {
        if raw.len() > 256 * 1024 {
            return;
        }
        let Ok((id, _, cells)) = serde_json::from_str::<(String, String, [Cell; 10])>(raw) else {
            return;
        };
        // v1 used auto selection. Its native backend name alone does not attest to hardware execution.
        for (index, mut cell) in cells.into_iter().enumerate() {
            let Some(Outcome::Measured(m)) = &mut cell.last else {
                continue;
            };
            let slot = index * 2 + 1;
            if !matches!(m.backend.as_str(), "libaom" | "libvpx" | "vpx" | "openh264") {
                continue;
            }
            m.execution = Some(Execution::Software);
            if cell.validate(slot) {
                cell.stale |= id != self.identity;
                self.cells[slot] = cell;
                self.dirty = true;
            }
        }
    }

    pub fn save(&self, store: &mut dyn eframe::Storage) {
        let mut results = Vec::new();
        for (i, format) in VideoFormat::FORMATS.iter().enumerate() {
            for (j, direction) in [Direction::Share, Direction::Watch].into_iter().enumerate() {
                let index = i * PATHS_PER_FORMAT + j * 2;
                results.push(serde_json::json!({
                    "codec": format.label(), "direction": direction.label(),
                    "hardware": self.cells[index], "software": self.cells[index + 1],
                }));
            }
        }
        store.set_string(
            Self::KEY,
            serde_json::json!({
                "schema_version": 2, "codec_build": self.identity, "render_adapter": self.adapter,
                "spec": BASELINE, "results": results,
            })
            .to_string(),
        );
    }

    fn paths(&self, format: VideoFormat, direction: Direction) -> &[Cell] {
        let i = VideoFormat::FORMATS
            .iter()
            .position(|f| *f == format)
            .expect("compiled format");
        let index = i * PATHS_PER_FORMAT + usize::from(direction == Direction::Watch) * 2;
        &self.cells[index..index + 2]
    }

    pub(crate) fn has_result(&self, format: VideoFormat, direction: Direction) -> bool {
        let paths = self.paths(format, direction);
        paths.iter().any(|c| {
            !c.stale && matches!(c.last, Some(Outcome::Measured(_) | Outcome::Unverified(_)))
        }) || paths.iter().all(|c| !c.stale && c.negative())
    }

    pub(crate) fn unavailable(&self, format: VideoFormat, direction: Direction) -> bool {
        self.paths(format, direction)
            .iter()
            .all(|c| !c.stale && !c.device_unconfirmed && c.negative())
    }

    pub(crate) fn finished(&self) -> bool {
        !self.cancelled
            && self.index == VideoFormat::FORMATS.len() * PATHS_PER_FORMAT
            && !self.running()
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
        let Some(trial) = Trial::at(self.index) else {
            return;
        };
        let opened = std::env::current_exe().and_then(|exe| {
            Command::new(exe)
                .args([
                    FLAG,
                    trial.format.label(),
                    trial.direction.label(),
                    trial.execution.label(),
                ])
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
        let cell = &mut self.cells[self.index];
        match result {
            Outcome::Interrupted(reason) => cell.interrupted = Some(reason),
            outcome if !Cell::result_valid(&outcome, self.index) => {
                cell.interrupted = Some(Interruption::Incomplete("Invalid measurement".into()));
            }
            Outcome::Unverified(_)
                if !cell.stale && matches!(cell.last, Some(Outcome::Measured(_))) =>
            {
                cell.interrupted = Some(Interruption::Incomplete(
                    "Execution class unconfirmed in latest test".into(),
                ));
            }
            valid => {
                cell.last = Some(valid);
                cell.stale = false;
                cell.device_unconfirmed = false;
                self.dirty = true;
                cell.interrupted = None;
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

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::Storage;
    #[cfg(unix)]
    #[test]
    fn timeout_advances_and_cancel_keeps_completed_cells() {
        let mut check = Check::default();
        check.cells[0].last = Some(Outcome::Measured(Measurement {
            backend: "fixture".into(),
            execution: None,
            device: None,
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

    #[derive(Default)]
    struct Memory(std::collections::HashMap<String, String>);
    impl eframe::Storage for Memory {
        fn get_string(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }
        fn set_string(&mut self, key: &str, value: String) {
            self.0.insert(key.into(), value);
        }
        fn remove_string(&mut self, key: &str) {
            self.0.remove(key);
        }
        fn flush(&mut self) {}
    }

    fn sample(name: &str, profile: &str, frames: usize) -> Outcome {
        let mut m = Measurement::new(
            name.into(),
            profile.into(),
            frames,
            Duration::from_millis(100),
            1500,
            None,
        );
        m.execution = match name {
            "native" => Some(Execution::Hardware),
            "openh264" => Some(Execution::Software),
            _ => None,
        };
        Outcome::Measured(m)
    }

    #[test]
    fn independent_paths_survive_reload_and_corruption_of_a_sibling() {
        let mut store = Memory::default();
        let mut check = Check::load(None, "first adapter".into());
        check.cells[0].last = Some(sample("native", "avc3.640028", 30));
        check.cells[1].last = Some(sample("openh264", "avc3.640028", 30));
        check.cells[2].last = Some(Outcome::NotIntegrated);
        check.save(&mut store);
        let loaded = Check::load(Some(&store), "first adapter".into());
        assert!(loaded.has_result(VideoFormat::H264, Direction::Share));
        assert!(!loaded.has_result(VideoFormat::H264, Direction::Watch));
        let available = loaded.selectable();
        let view = loaded.view(false, true, VideoFormat::H264, &available);
        let [hw, sw] = view.rows[0].encode.paths.unwrap();
        assert_eq!(hw.developer.execution, Some("hardware"));
        assert_eq!(sw.developer.execution, Some("software"));
        assert_eq!(hw.developer.backend, Some("native"));
        assert_eq!(sw.developer.backend, Some("openh264"));
        assert!(
            loaded
                .view(false, false, VideoFormat::H264, &available)
                .rows[0]
                .encode
                .paths
                .is_none()
        );
        let moved = Check::load(Some(&store), "new adapter".into());
        assert!(moved.cells[0].stale && !moved.cells[1].stale);
        let mut raw: serde_json::Value =
            serde_json::from_str(store.0.get(Check::KEY).unwrap()).unwrap();
        raw["results"][0]["hardware"]["last"]["Measured"]["frames"] = 0.into();
        store.set_string(Check::KEY, raw.to_string());
        let partial = Check::load(Some(&store), "first adapter".into());
        assert!(partial.cells[0].last.is_none());
        assert!(partial.has_result(VideoFormat::H264, Direction::Share));
        assert!(matches!(partial.cells[1].last, Some(Outcome::Measured(_))));
    }

    #[test]
    fn negative_only_after_all_paths_refuse_and_migrates_only_verified_classes() {
        let mut check = Check::load(None, "gpu".into());
        check.cells[0].last = Some(Outcome::NotIntegrated);
        assert!(!check.unavailable(VideoFormat::H264, Direction::Share));
        check.cells[0].last = Some(Outcome::Unavailable("no hardware encoder".into()));
        assert!(!check.has_result(VideoFormat::H264, Direction::Share));
        check.cells[1].last = Some(Outcome::Unavailable("no encoder".into()));
        assert!(check.unavailable(VideoFormat::H264, Direction::Share));
        assert!(check.has_result(VideoFormat::H264, Direction::Share));
        check.cells[1].stale = true;
        assert!(!check.unavailable(VideoFormat::H264, Direction::Share));

        let mut old: [Cell; 10] = Default::default();
        old[0].last = Some(sample("openh264", "avc3.640028", 30));
        old[1].last = Some(sample("videotoolbox", "avc3.640028", 8));
        let mut store = Memory::default();
        store.set_string(
            Check::LEGACY_KEY,
            serde_json::to_string(&(&check.identity, "gpu", old)).unwrap(),
        );
        let mut legacy: serde_json::Value =
            serde_json::from_str(&store.0[Check::LEGACY_KEY]).unwrap();
        legacy[2][0]["last"]["Measured"]
            .as_object_mut()
            .unwrap()
            .remove("execution");
        store.set_string(Check::LEGACY_KEY, legacy.to_string());
        let moved = Check::load(Some(&store), "gpu".into());
        assert!(moved.dirty);
        assert!(matches!(moved.cells[1].last, Some(Outcome::Measured(_))));
        assert!(moved.cells[0].last.is_none());
        assert!(!moved.has_result(VideoFormat::H264, Direction::Watch));
        store.set_string(Check::KEY, "corrupt-v2".into());
        let reset = Check::load(Some(&store), "gpu".into());
        assert!(!reset.has_result(VideoFormat::H264, Direction::Share));
    }

    #[test]
    fn verifies_media_identity_and_does_not_accept_software_in_hardware_slot() {
        let mut store = Memory::default();
        let mut check = Check::load(None, "renderer".into());
        let device = DeviceIdentity {
            id: "codec-device".into(),
            driver: Some("driver-a".into()),
        };
        let Outcome::Measured(mut m) = sample("native", "avc3.640028", 30) else {
            unreachable!()
        };
        m.device = Some(device.clone());
        check.cells[0].last = Some(Outcome::Measured(m));
        check.save(&mut store);
        let raw = store.0.get(Check::KEY).unwrap();
        let mut restored = Check::load(None, "renderer".into());
        restored.restore_v2_with(raw, |id| (id == device.id).then(|| device.clone()));
        assert!(restored.has_result(VideoFormat::H264, Direction::Share));
        let choices = restored.selectable();
        let view = restored.view(false, true, VideoFormat::H264, &choices);
        let hardware = view.rows[0].encode.paths.unwrap()[0];
        assert_eq!(hardware.developer.adapter, Some("codec-device"));
        assert_eq!(hardware.developer.driver, Some("driver-a"));
        restored.restore_v2_with(raw, |_| {
            Some(DeviceIdentity {
                id: device.id.clone(),
                driver: Some("driver-b".into()),
            })
        });
        assert!(restored.cells[0].stale);
        restored.restore_v2_with(raw, |_| None);
        assert!(restored.cells[0].stale);
        let mut swapped: serde_json::Value = serde_json::from_str(raw).unwrap();
        let wrong = &mut swapped["results"][0]["hardware"]["last"]["Measured"];
        wrong["backend"] = "libaom".into();
        // Even a bogus "hardware" tag cannot turn a known software library into an actual HW result.
        let mut reset = Check::load(None, "renderer".into());
        reset.restore_v2_with(&swapped.to_string(), |_| Some(device.clone()));
        assert!(reset.cells[0].last.is_none());
    }

    #[test]
    fn past_device_test_without_device_id_does_not_repeat_first_use() {
        use moqcast_ui::v2::codecs::CodecCapabilityStatus;
        let mut store = Memory::default();
        let mut check = Check::load(None, "display".into());
        // HEVC has no associated software decoder in this build. VideoToolbox can certify
        // hardware execution on a session without providing a media registry ID.
        check.cells[6].last = Some(sample("native", "hev1.1.6.L60.90", 8));
        check.cells[7].last = Some(Outcome::NotIntegrated);
        check.save(&mut store);
        for _ in 0..2 {
            let previous = Check::load(Some(&store), "display".into());
            assert!(previous.has_result(VideoFormat::H265, Direction::Watch));
            let formats = previous.selectable();
            let view = previous.view(false, true, VideoFormat::H264, &formats);
            let hardware = view.rows[1].decode.paths.unwrap()[0];
            assert_eq!(hardware.status, CodecCapabilityStatus::Recheck);
            assert_eq!(hardware.developer.adapter, None);
            previous.save(&mut store);
        }
        assert!(
            !Check::load(Some(&store), "changed".into())
                .has_result(VideoFormat::H265, Direction::Watch)
        );
        check.cells[6].last = Some(Outcome::Unavailable("no decoder".into()));
        check.save(&mut store);
        let restored = Check::load(Some(&store), "display".into());
        assert!(restored.has_result(VideoFormat::H265, Direction::Watch));
        assert!(!restored.unavailable(VideoFormat::H265, Direction::Watch));
        check.cells[6].last = Some(Outcome::NotIntegrated);
        check.save(&mut store);
        let unchanged_build = Check::load(Some(&store), "changed".into());
        assert!(unchanged_build.has_result(VideoFormat::H265, Direction::Watch));
        assert!(unchanged_build.unavailable(VideoFormat::H265, Direction::Watch));
    }

    #[test]
    fn unverified_output_is_never_displayed_as_hardware() {
        let mut check = Check::load(None, "renderer".into());
        let Outcome::Measured(output) = sample("mediafoundation", "avc3.640028", 8) else {
            unreachable!()
        };
        check.cells[2].last = Some(Outcome::Unverified(output));
        let selectable = check.selectable();
        let view = check.view(false, true, VideoFormat::H264, &selectable);
        let path = view.rows[0].decode.paths.unwrap()[0];
        assert_eq!(
            path.status,
            moqcast_ui::v2::codecs::CodecCapabilityStatus::Incomplete
        );
        assert_eq!(path.developer.execution, Some("Unconfirmed"));
        assert_eq!(path.developer.frames, Some(8));
        assert!(check.has_result(VideoFormat::H264, Direction::Watch));
        assert!(!check.unavailable(VideoFormat::H264, Direction::Watch));
        let mut store = Memory::default();
        check.save(&mut store);
        let restored = Check::load(Some(&store), "renderer".into());
        assert!(restored.has_result(VideoFormat::H264, Direction::Watch));
        assert!(matches!(
            restored.cells[2].last,
            Some(Outcome::Unverified(_))
        ));
    }

    #[test]
    fn invalid_metrics_and_short_bitrate_burst() {
        let mut m = Measurement {
            backend: "fixture".into(),
            execution: None,
            device: None,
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
