//! Process-local media observations for the explicitly requested local export.
mod payload;
pub use payload::PayloadTrack;

/// Generation and exclusive observation slots handed to the publishing operation.
pub struct PublicationTracks {
    /// Runtime generation of this publication.
    pub generation: u64,
    /// Observer owned by the video driver.
    pub video: PayloadTrack,
    /// Observer owned by the optional audio driver.
    pub audio: PayloadTrack,
    /// Local health tracker handle owned by the publishing task.
    pub health: PublicationHealth,
}

use crate::health::{
    HealthView, PublisherWindowInput, Reset, Role, SessionTracker, ViewerWindowInput,
};
use serde_json::{Value, json};
use std::sync::{Arc, LazyLock, Mutex};
use tracing::field::{Field, Visit};

static HISTORY: LazyLock<Mutex<History>> = LazyLock::new(Default::default);

/// Capture source selected for publication.
#[derive(Clone, Copy, Debug)]
pub enum Source {
    /// A display selected for publication.
    Display,
    /// A window selected for publication.
    Window,
}

/// Entry point used to watch a remote broadcast.
#[derive(Clone, Copy, Debug)]
pub enum WatchSource {
    /// Selected from Nearby.
    Nearby,
    /// Selected from the Relay directory.
    Relay,
}

#[derive(Clone, Copy, Debug)]
enum SessionSource {
    Publish(Source),
    Watch(WatchSource),
}

impl SessionSource {
    fn is_watch(self) -> bool {
        matches!(self, Self::Watch(_))
    }

    fn label(self) -> &'static str {
        match self {
            Self::Publish(Source::Display) => "display",
            Self::Publish(Source::Window) => "window",
            Self::Watch(WatchSource::Nearby) => "nearby",
            Self::Watch(WatchSource::Relay) => "relay",
        }
    }
}

fn now() -> i64 {
    (time::OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64
}

/// Allowlisted observations for one local media session.
#[derive(Clone, Debug)]
pub struct Record {
    payload: Option<payload::Payload>,
    health: Arc<Mutex<SessionTracker>>,
    id: u64,
    generation: u64,
    source: SessionSource,
    /// Requested backend selection at session start.
    pub policy: &'static str,
    /// Known codec family; never a raw catalog field.
    pub codec: Option<&'static str>,
    /// Codec family of the first successfully published access unit.
    pub published_codec: Option<&'static str>,
    /// Requested landscape bounds, independent of the actual source orientation.
    pub send_limit: Option<(u32, u32)>,
    /// Dimensions of the active encoder when that access unit was published.
    pub published_size: Option<(u32, u32)>,
    /// Allowlisted name of an encoder or decoder actually opened.
    pub backend: Option<&'static str>,
    /// Known dimensions from the selected source or rendition.
    pub dimensions: Option<(u32, u32)>,
    /// Reason reported by the active session for switching codec implementations.
    pub fallback_reason: Option<&'static str>,
    output_execution: Option<&'static str>,
    observed_backend: bool,
    opens: u32,
    started: i64,
    observed: i64,
    status: &'static str,
}

impl Record {
    /// Video and audio production rates in decimal Mbps, excluding transport overhead.
    pub fn payload_mbps(&self) -> (Option<f64>, Option<f64>) {
        self.payload
            .as_ref()
            .map(|p| p.sample())
            .unwrap_or_default()
    }

    /// Return the current local media health snapshot for this session.
    pub fn health(&self) -> HealthView {
        self.health.lock().unwrap().view()
    }

    fn observe_backend(&mut self, backend: Option<&'static str>) {
        self.backend = backend;
        self.output_execution = None;
        self.observed_backend = true;
        self.opens = self.opens.saturating_add(1);
        self.observed = now();
    }

    /// A known implementation class. A platform wrapper alone cannot establish execution.
    pub fn execution(&self) -> Option<&'static str> {
        if let Some(execution) = self.output_execution {
            return Some(execution);
        }
        match self.backend? {
            "openh264" | "vpx" | "libaom" | "libvpx" => Some("software"),
            "nvenc" | "nvdec" | "vaapi" => Some("hardware"),
            // The publishing SDK enumerates hardware MFTs. Accepting a D3D manager
            // on the decode side supplies no per-session acceleration verdict.
            "mediafoundation" if !self.source.is_watch() => Some("hardware"),
            _ => None,
        }
    }
    /// Source category without user-provided labels.
    pub fn source(&self) -> &'static str {
        self.source.label()
    }
    /// Whether a codec instance has supplied an observation.
    pub fn awaiting_backend(&self) -> bool {
        !self.observed_backend && self.status == "running"
    }
    fn json(&self) -> Value {
        json!({"session_id":self.id,"role": if self.source.is_watch() {"watch"} else {"publish"},
        "source":self.source(),"started_ms_utc":self.started,"observed_ms_utc":self.observed,
        "status":self.status,"requested":self.policy,"codec":self.codec,"published_codec":self.published_codec,
        "send_limit":self.send_limit,"published_dimensions":self.published_size,"backend":self.backend,
        "execution":self.execution(),"dimensions":self.dimensions,"backend_opens":self.opens,
        "backend_availability":if self.backend.is_some() {"observed"} else if self.awaiting_backend() {"pending"} else {"unavailable"},
        "failure_reason":Value::Null,
        "failure_stage": if self.status == "failed" { Some(if self.opens == 0 { "before_first_backend" } else { "after_backend_open" }) } else { None },
        "fallback_reason":self.fallback_reason,
        "health":self.health.lock().unwrap().export_json()})
    }
}

fn known_backend(name: &str) -> Option<&'static str> {
    [
        "openh264",
        "vpx",
        "libaom",
        "libvpx",
        "videotoolbox",
        "mediafoundation",
        "nvenc",
        "nvdec",
        "vaapi",
        "v4l2",
        "mediacodec",
    ]
    .into_iter()
    .find(|allowed| *allowed == name)
}

#[derive(Default)]
struct History {
    serial: u64,
    current: Option<Record>,
    ended: Option<Record>,
    publication_wake: Option<Box<dyn FnOnce() + Send>>,
}
impl History {
    fn publication(&self) -> Option<Record> {
        self.current
            .as_ref()
            .filter(|r| !r.source.is_watch())
            .cloned()
    }

    fn start(&mut self, generation: u64, source: SessionSource, policy: &'static str) -> u64 {
        if let Some(old) = self.current.as_ref() {
            self.end(old.id, "replaced");
        }
        self.serial += 1;
        let time = now();
        self.current = Some(Record {
            payload: (!source.is_watch()).then(payload::Payload::default),
            health: Arc::new(Mutex::new(SessionTracker::new(
                if source.is_watch() {
                    Role::Viewer
                } else {
                    Role::Publisher
                },
                generation,
            ))),
            id: self.serial,
            generation,
            source,
            policy,
            codec: None,
            published_codec: None,
            send_limit: None,
            published_size: None,
            backend: None,
            dimensions: None,
            fallback_reason: None,
            output_execution: None,
            observed_backend: false,
            opens: 0,
            started: time,
            observed: time,
            status: "running",
        });
        self.serial
    }
    fn end(&mut self, id: u64, status: &'static str) {
        if self.current.as_ref().is_some_and(|r| r.id == id) {
            let mut record = self.current.take().unwrap();
            record.status = status;
            record.observed = now();
            let reason = if status == "replaced" {
                Reset::Replaced
            } else {
                Reset::NoDemand
            };
            record.health.lock().unwrap().reset(reason);
            self.ended = Some(record);
            self.publication_wake = None;
        }
    }
}

/// Configured send limit and actual encoded dimensions for an active publication.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PublicationLimits {
    /// Configured landscape resolution limit, if any.
    pub send_limit: Option<(u32, u32)>,
    /// Actual encoded output dimensions, if observed.
    pub published_size: Option<(u32, u32)>,
}

/// Handle for feeding local publisher health windows without retaining catalog resources.
#[derive(Clone, Debug)]
pub struct PublicationHealth {
    id: u64,
    tracker: Arc<Mutex<SessionTracker>>,
}

impl PublicationHealth {
    /// Return the active send limit and encoded dimensions for this publication, if still current.
    pub fn limits(&self) -> PublicationLimits {
        let history = HISTORY.lock().unwrap();
        history
            .current
            .as_ref()
            .filter(|r| r.id == self.id && !r.source.is_watch())
            .map(|r| PublicationLimits {
                send_limit: r.send_limit,
                published_size: r.published_size,
            })
            .unwrap_or_default()
    }

    /// Observe one non-overlapping publisher window and wake the sharing UI on visible state changes.
    pub fn observe(&self, input: &PublisherWindowInput) {
        let changed = {
            let mut tracker = self.tracker.lock().unwrap();
            let before = tracker.view();
            let _ = tracker.observe_publisher(input);
            let after = tracker.view();
            before.debounced != after.debounced
                || before.suggest_720p_next_share != after.suggest_720p_next_share
        };
        if changed {
            wake_publication(self.id);
        }
    }

    /// Immediately clear publisher health baselines, streaks, and overload advice.
    pub fn reset(&self, reason: Reset) {
        let changed = {
            let mut tracker = self.tracker.lock().unwrap();
            let before = tracker.view();
            tracker.reset(reason);
            let after = tracker.view();
            before.debounced != after.debounced
                || before.suggest_720p_next_share != after.suggest_720p_next_share
                || before.latest.is_some() != after.latest.is_some()
        };
        if changed {
            wake_publication(self.id);
        }
    }
}

/// Handle for feeding local viewer health windows scoped to one watch session.
#[derive(Clone, Debug)]
pub struct WatchHealth {
    tracker: Arc<Mutex<SessionTracker>>,
}

impl WatchHealth {
    /// Observe one non-overlapping viewer window.
    pub fn observe(&self, input: &ViewerWindowInput) {
        let _ = self.tracker.lock().unwrap().observe_viewer(input);
    }

    /// Immediately clear viewer health baselines, streaks, and active alerts.
    pub fn reset(&self, reason: Reset) {
        self.tracker.lock().unwrap().reset(reason);
    }
}

fn wake_publication(id: u64) {
    let wake = {
        let mut history = HISTORY.lock().unwrap();
        history
            .current
            .as_ref()
            .is_some_and(|r| r.id == id && !r.source.is_watch())
            .then(|| history.publication_wake.take())
            .flatten()
    };
    if let Some(wake) = wake {
        wake();
    }
}

/// Owner of one measurement interval. Dropping an unfinished guard records cancellation, or failure during panic unwinding.
#[derive(Debug)]
pub struct Session {
    id: u64,
    generation: u64,
}
impl Session {
    /// Start an automatic decoder selection for this watch.
    pub fn watch(generation: u64, source: WatchSource) -> Self {
        let id = HISTORY
            .lock()
            .unwrap()
            .start(generation, SessionSource::Watch(source), "auto");
        Self { id, generation }
    }
    /// Begin the publisher record before preparing the requested source.
    pub fn publish(generation: u64, source: Source, hardware_only: bool) -> Self {
        let id = HISTORY.lock().unwrap().start(
            generation,
            SessionSource::Publish(source),
            if hardware_only { "hardware" } else { "auto" },
        );
        Self { id, generation }
    }
    /// Give the video and audio producers separate slots for this publication only.
    pub fn publication_tracks(&self) -> PublicationTracks {
        let h = HISTORY.lock().unwrap();
        let current = h.current.as_ref().filter(|r| r.id == self.id);
        let (video, audio) = current
            .and_then(|r| r.payload.clone())
            .unwrap_or_default()
            .tracks();
        let tracker = current.map(|r| r.health.clone()).unwrap_or_else(|| {
            Arc::new(Mutex::new(SessionTracker::new(
                Role::Publisher,
                self.generation,
            )))
        });
        PublicationTracks {
            generation: self.generation,
            video,
            audio,
            health: PublicationHealth {
                id: self.id,
                tracker,
            },
        }
    }
    /// Return a handle for feeding viewer health windows into this watch session.
    pub fn watch_health(&self) -> WatchHealth {
        let h = HISTORY.lock().unwrap();
        let tracker = h
            .current
            .as_ref()
            .filter(|r| r.id == self.id && r.source.is_watch())
            .map(|r| r.health.clone())
            .unwrap_or_else(|| {
                Arc::new(Mutex::new(SessionTracker::new(
                    Role::Viewer,
                    self.generation,
                )))
            });
        WatchHealth { tracker }
    }
    /// Record the selected limit before opening the publisher.
    pub fn set_send_limit(&self, bounds: (u32, u32)) {
        let mut history = HISTORY.lock().unwrap();
        if let Some(record) = history
            .current
            .as_mut()
            .filter(|r| r.id == self.id && !r.source.is_watch())
        {
            record.send_limit = Some(bounds);
        }
    }
    /// Original generation owned by the platform runtime.
    pub fn generation(&self) -> u64 {
        self.generation
    }
    /// Attribute typed capture-driver observations to the publication future.
    pub fn capture_span(&self) -> tracing::Span {
        tracing::info_span!(target:"moqcast_diagnostics::media","publication",media_id=self.id)
    }
    /// Scope SDK selection events to this decoder opening.
    pub fn decoder_span(&self) -> tracing::Span {
        tracing::info_span!(target:"moqcast_diagnostics::media","decoder_open",media_id=self.id)
    }
    /// Record only known dimensions and codec families.
    pub fn format(&self, codec: &str, size: Option<(u32, u32)>) {
        let mut history = HISTORY.lock().unwrap();
        if let Some(r) = history.current.as_mut().filter(|r| r.id == self.id) {
            r.backend = None;
            r.observed_backend = false;
            r.fallback_reason = None;
            r.output_execution = None;
            r.codec = match codec.split('.').next() {
                Some("avc1" | "avc3" | "H264") => Some("H.264"),
                Some("hev1" | "hvc1") => Some("H.265"),
                Some("av01" | "AV1") => Some("AV1"),
                Some("vp8" | "vp08" | "VP8") => Some("VP8"),
                Some("vp9" | "vp09" | "VP9") => Some("VP9"),
                _ if codec == "H.264" => Some("H.264"),
                _ if codec == "H.265" => Some("H.265"),
                _ => None,
            };
            r.dimensions = size;
            r.observed = now();
        }
    }
    /// Store the first decoded frame size for the selected rendition.
    pub fn frame_size(&self, width: u32, height: u32) {
        if let Some(record) = HISTORY
            .lock()
            .unwrap()
            .current
            .as_mut()
            .filter(|r| r.id == self.id)
        {
            record.dimensions = Some((width, height));
            record.observed = now();
        }
    }
    /// Record the instance actually opened, independently of the presentation surface.
    pub fn decoder(&self, name: &str) {
        if let Some(record) = HISTORY
            .lock()
            .unwrap()
            .current
            .as_mut()
            .filter(|r| r.id == self.id)
        {
            record.observe_backend(known_backend(name));
        }
    }
    /// The owner confirmed that this media operation was stopped.
    pub fn stopped(&self) {
        HISTORY.lock().unwrap().end(self.id, "stopped");
    }
    /// Record completion before the runtime discards the result.
    pub fn finish(&self, failed: bool) {
        HISTORY
            .lock()
            .unwrap()
            .end(self.id, if failed { "failed" } else { "ended" });
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        let status = if std::thread::panicking() {
            "failed"
        } else {
            "cancelled"
        };
        HISTORY.lock().unwrap().end(self.id, status);
    }
}

/// Read only the record belonging to the displayed watch.
pub fn watch_record(generation: u64) -> Option<Record> {
    HISTORY
        .lock()
        .unwrap()
        .current
        .as_ref()
        .filter(|r| r.source.is_watch() && r.generation == generation)
        .cloned()
}
/// Read the current local publication.
pub fn publication() -> Option<Record> {
    HISTORY.lock().unwrap().publication()
}

/// Codec and encoded size actually published in hardware by the last completed session.
/// A new session supersedes this evidence. UI callers never wait for a media update.
pub fn last_hardware_output() -> Option<(&'static str, (u32, u32))> {
    let history = HISTORY.try_lock().ok()?;
    let record = history.ended.as_ref()?;
    if history.current.is_some()
        || record.source.is_watch()
        || !matches!(record.status, "stopped" | "ended")
        || record.output_execution != Some("hardware")
        || record.published_codec != record.codec
    {
        return None;
    }
    Some((record.published_codec?, record.published_size?))
}

/// Read the current publication and arm the sharing panel for the next change.
/// Repeated reads share one pending notification until the output changes or the session ends.
pub fn publication_on_change(wake: impl FnOnce() + Send + 'static) -> Option<Record> {
    let mut history = HISTORY.lock().unwrap();
    let record = history.publication()?;
    if history.publication_wake.is_none() {
        history.publication_wake = Some(Box::new(wake));
    }
    Some(record)
}

pub(crate) fn snapshot() -> Value {
    let (current, ended, exported) = {
        let history = HISTORY.lock().unwrap();
        (history.current.clone(), history.ended.clone(), now())
    };
    json!({"version":1, "exported_ms_utc":exported,"current":current.as_ref().map(Record::json),"last_ended":ended.as_ref().map(Record::json)})
}

pub(crate) fn attach_build(summary: &mut Value, build: &crate::BuildInfo) {
    // Correlate exports from the same build without including internal provenance strings.
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    (
        &build.app_version,
        &build.build_identity,
        &build.source_identity,
        &build.dependency_identity,
        &build.os,
    )
        .hash(&mut hasher);
    summary["build_fingerprint"] = json!(format!("{:016x}", hasher.finish()));
    summary["app_version"] = json!(build.app_version);
    summary["platform"] = json!(build.os);
}
#[derive(Default)]
pub(crate) struct MediaId(pub u64);
impl Visit for MediaId {
    fn record_u64(&mut self, f: &Field, v: u64) {
        if f.name() == "media_id" {
            self.0 = v;
        }
    }
    fn record_debug(&mut self, _: &Field, _: &dyn std::fmt::Debug) {}
}
#[derive(Default)]
pub(crate) struct FirstOutput {
    backend: Option<&'static str>,
    execution: Option<&'static str>,
    codec: Option<&'static str>,
    width: Option<u32>,
    height: Option<u32>,
}
impl Visit for FirstOutput {
    fn record_str(&mut self, field: &Field, value: &str) {
        if matches!(field.name(), "encoder" | "decoder") {
            self.backend = known_backend(value);
        } else if field.name() == "execution" {
            self.execution = ["software", "hardware"].into_iter().find(|v| *v == value);
        } else if field.name() == "published_codec" {
            self.codec = match value {
                "h264" => Some("H.264"),
                "h265" => Some("H.265"),
                "av1" => Some("AV1"),
                "vp8" => Some("VP8"),
                "vp9" => Some("VP9"),
                _ => None,
            };
        }
    }
    fn record_u64(&mut self, field: &Field, value: u64) {
        match field.name() {
            "coded_width" => self.width = u32::try_from(value).ok(),
            "coded_height" => self.height = u32::try_from(value).ok(),
            _ => {}
        }
    }
    fn record_debug(&mut self, _: &Field, _: &dyn std::fmt::Debug) {}
}
impl FirstOutput {
    pub fn apply(self, id: u64, watch: bool) {
        let mut history = HISTORY.lock().unwrap();
        let Some(r) = history
            .current
            .as_mut()
            .filter(|r| r.id == id && r.source.is_watch() == watch)
        else {
            return;
        };
        if watch {
            if self.backend.is_some() && self.backend == r.backend {
                r.output_execution = self.execution;
            }
            return;
        }

        let displayed = |r: &Record| {
            (
                r.published_codec,
                r.published_size,
                r.backend,
                r.execution(),
                r.awaiting_backend(),
            )
        };
        let previous = displayed(r);
        r.observe_backend(self.backend);
        r.published_codec = self.codec;
        r.published_size = self.width.zip(self.height);
        if self.backend.is_some() {
            r.output_execution = self.execution;
        }
        if previous != displayed(r)
            && let Some(wake) = history.publication_wake.take()
        {
            drop(history);
            wake();
        }
    }
}

#[derive(Default)]
pub(crate) struct Fallback(pub Option<&'static str>);

impl Visit for Fallback {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "fallback_reason" {
            self.0 = ["hardware_startup_failed", "hardware_candidates_refused"]
                .into_iter()
                .find(|reason| *reason == value);
        }
    }
    fn record_debug(&mut self, _: &Field, _: &dyn std::fmt::Debug) {}
}

pub(crate) fn codec_fallback(id: u64, watch: bool, reason: &'static str) {
    if let Some(r) = HISTORY
        .lock()
        .unwrap()
        .current
        .as_mut()
        .filter(|r| r.id == id && r.source.is_watch() == watch)
    {
        r.fallback_reason = Some(reason);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BuildInfo, Config, ExportRequest, Paths};
    use std::io::Read;
    use tracing_subscriber::prelude::*;

    // Media history is process-wide in the application and in this unit-test binary.
    static SESSION_TEST: Mutex<()> = Mutex::new(());

    #[test]
    fn hardware_output_requires_a_completed_publication_with_confirmed_execution() {
        let _lock = SESSION_TEST.lock().unwrap();
        let output = |execution| FirstOutput {
            backend: Some("videotoolbox"),
            execution,
            codec: Some("H.265"),
            width: Some(1920),
            height: Some(1080),
        };
        let share = Session::publish(1, Source::Display, false);
        share.format("H.265", None);
        output(Some("hardware")).apply(share.id, false);
        assert_eq!(last_hardware_output(), None);
        share.stopped();
        assert_eq!(last_hardware_output(), Some(("H.265", (1920, 1080))));
        {
            let _busy = HISTORY.lock().unwrap();
            assert_eq!(last_hardware_output(), None);
        }

        let watch = Session::watch(2, WatchSource::Nearby);
        assert_eq!(last_hardware_output(), None);
        watch.decoder("videotoolbox");
        output(Some("hardware")).apply(watch.id, true);
        watch.stopped();
        assert_eq!(last_hardware_output(), None);

        for (execution, failed) in [
            (None, false),
            (Some("software"), false),
            (Some("hardware"), true),
        ] {
            let next = Session::publish(3, Source::Display, false);
            next.format("H.265", None);
            output(execution).apply(next.id, false);
            output(Some("hardware")).apply(share.id, false);
            next.finish(failed);
            assert_eq!(last_hardware_output(), None);
        }
    }

    #[test]
    fn publication_wakes_once_per_visible_change_and_never_for_a_replaced_session() {
        let _lock = SESSION_TEST.lock().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let observe = || {
            let tx = tx.clone();
            publication_on_change(move || tx.send(publication().unwrap().published_size).unwrap())
        };
        let output = |width| FirstOutput {
            backend: Some("openh264"),
            codec: Some("H.264"),
            width: Some(width),
            height: Some(96),
            ..Default::default()
        };

        let first = Session::publish(1, Source::Window, false);
        first.set_send_limit((1280, 720));
        let initial = publication().unwrap();
        assert_eq!(initial.send_limit, Some((1280, 720)));
        assert_eq!(initial.published_size, None);
        assert!(observe().unwrap().awaiting_backend());
        output(160).apply(first.id, false);
        assert_eq!(rx.try_recv().unwrap(), Some((160, 96)));
        assert_eq!(observe().unwrap().published_size, Some((160, 96)));
        output(160).apply(first.id, false);
        assert!(rx.try_recv().is_err());
        output(320).apply(first.id, false);
        assert_eq!(rx.try_recv().unwrap(), Some((320, 96)));
        assert_eq!(publication().unwrap().opens, 3);

        observe().unwrap();
        let next = Session::publish(1, Source::Display, false);
        first.set_send_limit((1920, 1080));
        assert_eq!(publication().unwrap().send_limit, None);
        output(480).apply(next.id, false);
        assert!(rx.try_recv().is_err());
        assert_eq!(observe().unwrap().published_size, Some((480, 96)));
        first.stopped();
        output(160).apply(first.id, false);
        output(160).apply(next.id, true);
        assert!(rx.try_recv().is_err());
        assert_eq!(publication().unwrap().published_size, Some((480, 96)));
        output(640).apply(next.id, false);
        assert_eq!(rx.try_recv().unwrap(), Some((640, 96)));
        next.stopped();
        assert!(observe().is_none());
    }

    #[test]
    fn delayed_zip_write_keeps_the_session_at_destination_confirmation() {
        let _lock = SESSION_TEST.lock().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let config =
            Config::new(Paths::for_test(temp.path()), BuildInfo::new("test")).with_stderr(false);
        let (handle, _worker, _layer) = crate::build(config);
        let first = Session::watch(30, WatchSource::Nearby);
        first.decoder("openh264");
        let confirmed = handle.prepare_export(temp.path().join("confirmed.zip"));

        first.stopped();
        let second = Session::watch(31, WatchSource::Relay);
        second.decoder("nvdec");
        let written = std::thread::spawn(confirmed).join().unwrap().unwrap();
        let mut archive =
            zip::ZipArchive::new(std::fs::File::open(written.path()).unwrap()).unwrap();
        let summary: Value =
            serde_json::from_reader(archive.by_name("media-session.json").unwrap()).unwrap();
        assert_eq!(summary["current"]["session_id"], first.id);
        assert_eq!(summary["current"]["role"], "watch");
        assert_eq!(summary["current"]["source"], "nearby");
        assert_eq!(summary["current"]["status"], "running");
        assert_eq!(summary["current"]["backend"], "openh264");
        assert_eq!(watch_record(31).unwrap().backend, Some("nvdec"));
        second.finish(false);
        let written = handle
            .export(ExportRequest::new(temp.path().join("relay-ended.zip")))
            .unwrap();
        let mut archive =
            zip::ZipArchive::new(std::fs::File::open(written.path()).unwrap()).unwrap();
        let summary: Value =
            serde_json::from_reader(archive.by_name("media-session.json").unwrap()).unwrap();
        assert!(summary["current"].is_null());
        assert_eq!(summary["last_ended"]["session_id"], second.id);
        assert_eq!(summary["last_ended"]["role"], "watch");
        assert_eq!(summary["last_ended"]["source"], "relay");
        assert_eq!(summary["last_ended"]["status"], "ended");
        assert_eq!(summary["last_ended"]["backend"], "nvdec");
    }

    #[test]
    fn session_observations_are_scoped_latched_and_exported_at_request_time() {
        let _lock = SESSION_TEST.lock().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let build = BuildInfo::new("1.0.0").with_build_identity("private-test-build");
        let config = Config::new(Paths::for_test(temp.path()), build)
            .with_minimal_export_metadata()
            .with_private_location_redaction()
            .with_stderr(false);
        let (handle, _worker, layer) = crate::build(config);
        let subscriber = tracing::Dispatch::new(tracing_subscriber::registry().with(layer));
        let read = |name: &str| {
            let mut zip =
                zip::ZipArchive::new(std::fs::File::open(temp.path().join(name)).unwrap()).unwrap();
            let mut text = String::new();
            zip.by_name("media-session.json")
                .unwrap()
                .read_to_string(&mut text)
                .unwrap();
            for private in [
                "secret-window-title",
                "token=TEST",
                "private-test-build",
                "10.1.2.3",
                "moqcast.screen/",
            ] {
                assert!(!text.contains(private));
            }
            serde_json::from_str::<Value>(&text).unwrap()
        };
        let old = Session::publish(10, Source::Window, false);
        old.set_send_limit((1280, 720));
        assert!(publication().unwrap().awaiting_backend());
        tracing::dispatcher::with_default(&subscriber, || {
            old.capture_span().in_scope(|| {
                tracing::info!(target:"moq_video::encode::producer", encoder="openh264", device="secret-window-title", "probe");
            });
            assert!(publication().unwrap().awaiting_backend());
            let event = || {
                tracing::info!(target:"moq_video::encode::producer",
                encoder="openh264", published_codec="h264", execution="software",
                coded_width=640u32, coded_height=360u32, "published first video output")
            };
            event();
            assert!(publication().unwrap().awaiting_backend());
            old.capture_span().in_scope(event);
        });
        assert_eq!(publication().unwrap().execution(), Some("software"));
        let running = ExportRequest::new(temp.path().join("running.zip"));
        old.stopped();
        let first = Session::watch(11, WatchSource::Nearby);
        for (codec, expected) in [("av01.0.04M.08", "AV1"), ("vp8", "VP8"), ("vp09.00", "VP9")] {
            first.format(codec, None);
            assert_eq!(watch_record(11).unwrap().codec, Some(expected));
        }
        tracing::dispatcher::with_default(&subscriber, || {
            first.decoder_span().in_scope(|| {
                tracing::warn!(target:"moq_video::decode::backend",
                decoder="openh264", refused="secret-window-title", "selection")
            });
        });
        first.decoder("openh264");
        first.finish(false);
        let second = Session::watch(12, WatchSource::Relay);
        assert!(watch_record(11).is_none());
        first.decoder("mediafoundation");
        first.finish(true);
        assert!(watch_record(12).unwrap().awaiting_backend());
        second.format("avc1.42c01e", Some((1280, 720)));
        tracing::dispatcher::with_default(&subscriber, || {
            let warning = || {
                tracing::warn!(target:"moq_video::decode::backend",
                decoder="openh264", refused="private-probe-error", "selection")
            };
            // The non-Apple SDK opens the decoder on its own uninstrumented thread.
            second.decoder_span().in_scope(|| {
                std::thread::scope(|threads| {
                    threads.spawn(|| tracing::dispatcher::with_default(&subscriber, warning));
                });
            });
            first.decoder_span().in_scope(warning);
            second.capture_span().in_scope(warning);
        });
        assert!(watch_record(12).unwrap().fallback_reason.is_none());
        second.decoder("openh264");
        handle.export(running).unwrap();
        handle
            .export(ExportRequest::new(temp.path().join("pair.zip")))
            .unwrap();
        let a = read("running.zip");
        assert_eq!(a["current"]["role"], "publish");
        assert_eq!(a["current"]["source"], "window");
        assert_eq!(a["current"]["status"], "running");
        assert_eq!(a["current"]["backend"], "openh264");
        assert_eq!(a["current"]["published_codec"], "H.264");
        assert_eq!(a["current"]["send_limit"], json!([1280, 720]));
        assert_eq!(a["current"]["published_dimensions"], json!([640, 360]));
        assert_eq!(a["current"]["backend_opens"], 1);
        let pair = read("pair.zip");
        assert_ne!(
            pair["current"]["session_id"],
            pair["last_ended"]["session_id"]
        );
        assert_eq!(pair["current"]["role"], "watch");
        assert_eq!(pair["current"].get("send_limit"), Some(&Value::Null));
        assert_eq!(pair["current"]["source"], "relay");
        assert_eq!(pair["current"]["status"], "running");
        assert_eq!(pair["last_ended"]["role"], "watch");
        assert_eq!(pair["last_ended"]["source"], "nearby");
        assert_eq!(pair["last_ended"]["status"], "ended");
        assert!(publication().is_none());
        assert_eq!(pair["current"]["requested"], "auto");
        assert_eq!(pair["last_ended"]["requested"], "auto");
        assert_eq!(
            pair["last_ended"]["fallback_reason"],
            "hardware_candidates_refused"
        );
        assert!(pair["current"]["fallback_reason"].is_null());
        assert_eq!(pair["current"]["backend"], pair["last_ended"]["backend"]);
        second.decoder("nvdec");
        assert_eq!(watch_record(12).unwrap().execution(), Some("hardware"));
        second.decoder("mediafoundation");
        assert_eq!(watch_record(12).unwrap().execution(), None);
        second.decoder("videotoolbox");
        assert_eq!(watch_record(12).unwrap().execution(), None);
        tracing::dispatcher::with_default(&subscriber, || {
            let output = || {
                tracing::info!(target: "moq_video::decode::consumer",
                first_decoded_output=true, decoder="videotoolbox", execution="hardware")
            };
            first.decoder_span().in_scope(output);
            second.capture_span().in_scope(output);
            assert_eq!(watch_record(12).unwrap().execution(), None);
            second.decoder_span().in_scope(output);
            assert_eq!(watch_record(12).unwrap().execution(), Some("hardware"));
            second.decoder_span().in_scope(|| {
                tracing::warn!(target: "moq_video::decode::backend",
                decoder="videotoolbox", fallback_reason="hardware_startup_failed")
            });
            assert_eq!(
                watch_record(12).unwrap().fallback_reason,
                Some("hardware_startup_failed")
            );
        });
        second.decoder("https://10.1.2.3/moqcast.screen/token=TEST");
        let record = watch_record(12).unwrap();
        assert!(record.backend.is_none() && !record.awaiting_backend());
        assert_eq!(record.opens, 5);
        drop(second);
        assert_eq!(snapshot()["last_ended"]["status"], "cancelled");
        let failed = Session::watch(13, WatchSource::Relay);
        failed.finish(true);
        handle
            .export(ExportRequest::new(temp.path().join("failed.zip")))
            .unwrap();
        let failure = read("failed.zip");
        assert!(failure["last_ended"]["failure_reason"].is_null());
        assert_eq!(failure["version"], 1);
        assert!(failure["current"].is_null());
        assert_eq!(
            failure["last_ended"]["failure_stage"],
            "before_first_backend"
        );
        assert_eq!(failure["last_ended"]["backend_availability"], "unavailable");
        assert_eq!(failure["build_fingerprint"], pair["build_fingerprint"]);
    }
}
