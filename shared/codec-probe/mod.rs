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
    /// Revalidated on every load before displaying a saved measurement.
    #[serde(skip)]
    device_unconfirmed: bool,
    #[serde(skip)]
    interrupted: Option<Interruption>,
}
impl Cell {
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
    pub dirty: bool,
    identity: String,
    adapter: String,
}
impl Check {
    const KEY: &'static str = "moqcast.codec-check.results.v2";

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
        if let Some(raw) = storage.and_then(|store| store.get_string(Self::KEY)) {
            check.restore_v2(&raw);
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

    pub fn running(&self) -> bool {
        self.active.is_some()
    }
    pub fn start(&mut self) {
        if self.running() {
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
    pub fn tick(&mut self) {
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
        check.tick();
        assert_eq!(check.index, 1);
        assert!(matches!(
            &check.cells[0].interrupted,
            Some(Interruption::Incomplete(reason)) if reason == "Probe timed out"
        ));
        assert!(check.running());
        assert!(matches!(check.cells[0].last, Some(Outcome::Measured(_))));
        check.cancel("Cancelled");
        assert!(!check.running() && check.cancelled);
        assert_eq!(check.index, 1);
        assert!(matches!(check.cells[0].last, Some(Outcome::Measured(_))));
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
        let view = check.view(false);
        let encoder = &view.rows[0].encode;
        assert_eq!(encoder.status, CodecCapabilityStatus::Busy);
        assert_eq!(
            encoder.last_valid.as_ref().unwrap().status,
            CodecCapabilityStatus::Passed
        );
        assert_eq!(view.rows[0].decode.status, CodecCapabilityStatus::Untested);
        check.cells[0].interrupted = None;
        let view = check.view(false);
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
    fn decode_summary_names_the_working_path_and_scopes_unavailability_to_the_app() {
        use moqcast_ui::v2::codecs::CodecCapabilityStatus;

        let mut check = Check::default();
        // H.264 can be watched in software when its hardware path refuses the input.
        check.cells[2].last = Some(Outcome::Unavailable("input type refused".into()));
        check.cells[3].last = Some(sample("openh264", "avc3.640028", 8));
        // H.265 has no software path to use when the native decoder is missing.
        check.cells[6].last = Some(Outcome::Unavailable("no decoder MFT found".into()));
        check.cells[7].last = Some(Outcome::NotIntegrated);
        for chinese in [true, false] {
            let view = check.view(chinese);
            let decoded = &view.rows[0].decode;
            assert_eq!(decoded.status, CodecCapabilityStatus::Passed);
            assert!(decoded.reason.contains(if chinese {
                "软件路径"
            } else {
                "software path"
            }));
            let hevc = &view.rows[1].decode;
            assert_eq!(hevc.status, CodecCapabilityStatus::Unavailable);
            assert!(hevc.reason.contains("MoQCast"));
            let [hw, sw] = hevc.paths.unwrap();
            assert_eq!(hw.developer.detail, Some("no decoder MFT found"));
            assert_eq!(
                sw.developer.detail,
                Some(if chinese {
                    "当前版本未接入"
                } else {
                    "Not integrated in this build"
                })
            );
        }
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

        let view = loaded.view(false);
        let [hw, sw] = view.rows[0].encode.paths.unwrap();
        assert_eq!(hw.developer.execution, Some("hardware"));
        assert_eq!(sw.developer.execution, Some("software"));
        assert_eq!(hw.developer.backend, Some("native"));
        assert_eq!(sw.developer.backend, Some("openh264"));
        let moved = Check::load(Some(&store), "new adapter".into());
        assert!(moved.cells[0].stale && !moved.cells[1].stale);
        let mut raw: serde_json::Value =
            serde_json::from_str(store.0.get(Check::KEY).unwrap()).unwrap();
        raw["results"][0]["hardware"]["last"]["Measured"]["frames"] = 0.into();
        store.set_string(Check::KEY, raw.to_string());
        let partial = Check::load(Some(&store), "first adapter".into());
        assert!(partial.cells[0].last.is_none());

        assert!(matches!(partial.cells[1].last, Some(Outcome::Measured(_))));
    }

    #[test]
    fn standalone_storage_neither_imports_nor_overwrites_desktop_settings() {
        let mut store = Memory::default();
        let mut seed = Check::load(None, "test adapter".into());
        seed.cells[1].last = Some(sample("openh264", "avc3.640028", 30));
        seed.save(&mut store);
        let previous = store.0.remove(Check::KEY).unwrap();
        for key in [
            "moqcast.local-codec-check.v1",
            "moqcast.local-codec-check.v2",
        ] {
            store.set_string(key, previous.clone());
        }
        store.set_string("moqcast.default-share-format", "VP9".into());
        let product_values = store.0.clone();
        let isolated = Check::load(Some(&store), "test adapter".into());
        assert!(isolated.cells.iter().all(|cell| cell.last.is_none()));
        isolated.save(&mut store);
        assert!(store.0.remove(Check::KEY).is_some());
        assert_eq!(store.0, product_values);
        store.set_string(Check::KEY, "corrupt".into());
        assert!(
            Check::load(Some(&store), "test adapter".into())
                .cells
                .iter()
                .all(|cell| cell.last.is_none())
        );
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

        let view = restored.view(false);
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
    fn hardware_receipt_without_device_id_requires_recheck_after_reload() {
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

            let view = previous.view(false);
            let hardware = view.rows[1].decode.paths.unwrap()[0];
            assert_eq!(hardware.status, CodecCapabilityStatus::Recheck);
            assert_eq!(hardware.developer.adapter, None);
            previous.save(&mut store);
        }
    }

    #[test]
    fn unverified_output_is_never_displayed_as_hardware() {
        let mut check = Check::load(None, "renderer".into());
        let Outcome::Measured(output) = sample("mediafoundation", "avc3.640028", 8) else {
            unreachable!()
        };
        check.cells[2].last = Some(Outcome::Unverified(output));
        let view = check.view(false);
        let path = view.rows[0].decode.paths.unwrap()[0];
        assert_eq!(
            path.status,
            moqcast_ui::v2::codecs::CodecCapabilityStatus::Incomplete
        );
        assert_eq!(path.developer.execution, Some("Unconfirmed"));
        assert_eq!(path.developer.frames, Some(8));

        let mut store = Memory::default();
        check.save(&mut store);
        let restored = Check::load(Some(&store), "renderer".into());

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
