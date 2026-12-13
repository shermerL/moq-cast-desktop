//! Bounded local diagnostics shared by MoQCast desktop applications.

#![deny(missing_docs)]

mod config;
mod export;
mod filter;
mod kuic;
pub mod media;
mod output;
mod quic_context;
mod ring;
mod worker;

use std::collections::BTreeMap;
use std::fmt::{self, Write as _};
use std::fs;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::str::FromStr as _;
use std::sync::{Arc, RwLock};
use std::thread;

pub use config::{BuildInfo, Config, FileStatus, PathError, Paths, Platform};
pub use export::{ExportError, ExportRequest, ExportResult};
pub use ring::{Entry, LogLevel, Snapshot};
use serde_json::json;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tracing::field::{Field, Visit};
use tracing::{Event, Metadata, Subscriber};
use tracing_log::NormalizeEvent;
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{Layer, Registry};

use crate::config::BuildInfo as InternalBuildInfo;
use crate::filter::FilterPolicy;
use crate::output::RotatingOutput;
use crate::ring::Ring;
use crate::worker::{ExportContext, WorkerGuard, Writer};

const MAX_RENDERED_EVENT_BYTES: usize = 16 * 1024;
const MAX_CONTEXT_BYTES: usize = 1024;
const MAX_LOG_LINE_BYTES: usize = 128 * 1024;
const TRUNCATED_SUFFIX: &str = " [truncated]";

/// An initialized local diagnostics pipeline and its shutdown flush guard.
pub struct Diagnostics {
    handle: Handle,
    _worker: Option<WorkerGuard>,
}

impl Diagnostics {
    /// Return a cloneable runtime and UI handle.
    pub fn handle(&self) -> Handle {
        self.handle.clone()
    }
}

/// A cloneable handle for runtime filtering, snapshots, paths, and local export.
#[derive(Clone)]
pub struct Handle {
    inner: Arc<Inner>,
}

impl Handle {
    /// Enable or disable detailed diagnostics for the fixed allowed target set.
    pub fn set_detailed(&self, detailed: bool) {
        self.inner.filter.set_detailed(detailed);
    }

    /// Return whether detailed diagnostics are enabled.
    pub fn detailed(&self) -> bool {
        self.inner.filter.detailed()
    }

    /// Return the active filter description included in exports.
    pub fn active_filter(&self) -> String {
        self.inner.filter.description()
    }

    /// Return whether persistent local diagnostic files are available.
    pub fn file_status(&self) -> FileStatus {
        self.inner
            .file_status
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    /// Return the current ring revision without cloning its entries.
    pub fn revision(&self) -> u64 {
        self.inner.ring.revision()
    }

    /// Return a stable bounded snapshot of application log entries.
    pub fn snapshot(&self) -> Snapshot {
        self.inner.ring.snapshot(self.dropped_count())
    }

    /// Return diagnostics dropped by the lossy writer queue or contended ring.
    pub fn dropped_count(&self) -> u64 {
        self.inner
            .writer
            .dropped()
            .saturating_add(self.inner.ring.contention_dropped())
    }

    /// Return the recommended timestamped ZIP filename for a local export.
    pub fn recommended_export_name(&self) -> String {
        export::recommended_name(OffsetDateTime::now_utc())
    }

    /// Capture the media summary at destination confirmation and return the work for the export thread.
    pub fn prepare_export(
        &self,
        destination: PathBuf,
    ) -> impl FnOnce() -> Result<ExportResult, ExportError> + Send + 'static {
        let handle = self.clone();
        let request = ExportRequest::new(destination);
        move || handle.export(request)
    }

    /// Flush logs and write them with environment metadata to a local ZIP.
    pub fn export(&self, request: ExportRequest) -> Result<ExportResult, ExportError> {
        let log_dir = self
            .file_status()
            .directory()
            .map(Path::to_owned)
            .ok_or(ExportError::FileOutputUnavailable)?;
        self.inner.writer.export(
            ExportContext {
                log_dir,
                build: self.inner.build.clone(),
                minimal_export_metadata: self.inner.minimal_export_metadata,
                owner_only_file_permissions: self.inner.owner_only_file_permissions,
                active_filter: self.active_filter(),
                losses: self
                    .inner
                    .writer
                    .losses(self.inner.ring.contention_dropped()),
            },
            request,
        )
    }
}

struct Inner {
    file_status: RwLock<FileStatus>,
    build: InternalBuildInfo,
    minimal_export_metadata: bool,
    owner_only_file_permissions: bool,
    filter: FilterPolicy,
    ring: Arc<Ring>,
    writer: Writer,
}

/// Install the bounded local diagnostics subscriber for this process.
pub fn init(config: Config) -> Diagnostics {
    let (handle, worker, layer) = build(config);
    if let Err(error) = Registry::default().with(layer).try_init() {
        let reason = format!("diagnostics subscriber unavailable: {error}");
        eprintln!("MoQCast diagnostics degraded: {reason}");
        *handle
            .inner
            .file_status
            .write()
            .unwrap_or_else(|error| error.into_inner()) = FileStatus::Unavailable(reason);
    } else if handle.file_status().unavailable_reason().is_some() {
        tracing::warn!(
            diagnostics_status = "file-output-unavailable",
            "persistent diagnostics unavailable; bounded memory and stderr remain active"
        );
    }
    Diagnostics {
        handle,
        _worker: worker,
    }
}

fn build(config: Config) -> (Handle, Option<WorkerGuard>, DiagnosticsLayer) {
    let redact_private_locations = config.redact_private_locations;
    let owner_only_file_permissions = config.owner_only_file_permissions;
    let file_result = config.paths.as_ref().map(|paths| {
        fs::create_dir_all(paths.log_dir())?;
        let output = RotatingOutput::new(
            &paths.active_log(),
            config.max_file_bytes,
            config.max_log_files,
            config.stderr,
            config.max_file_age,
            config.owner_only_file_permissions,
        )?;
        let details = RotatingOutput::new(
            &paths.log_dir().join(config::DETAIL_LOG_NAME),
            config.max_file_bytes,
            config.max_log_files.min(config::MAX_DETAIL_LOG_FILES),
            config.stderr,
            config.max_file_age,
            config.owner_only_file_permissions,
        )?;
        let (writer, worker) = Writer::spawn(
            Box::new(output),
            Some(Box::new(details)),
            config.queue_capacity,
        )?;
        Ok::<_, std::io::Error>((writer, worker, paths.log_dir().to_owned()))
    });
    let (writer, worker, file_status) = match file_result {
        Some(Ok((writer, worker, log_dir))) => {
            (writer, Some(worker), FileStatus::Available(log_dir))
        }
        result => {
            let reason = match result {
                Some(Err(error)) => {
                    format!("local file diagnostics initialization failed: {error}")
                }
                None => config
                    .file_unavailable_reason
                    .clone()
                    .unwrap_or_else(|| "local file diagnostics were not configured".to_owned()),
                Some(Ok(_)) => unreachable!(),
            };
            match Writer::spawn(output::fallback(config.stderr), None, config.queue_capacity) {
                Ok((writer, worker)) => (writer, Some(worker), FileStatus::Unavailable(reason)),
                Err(error) => (
                    Writer::disabled(),
                    None,
                    FileStatus::Unavailable(format!(
                        "{reason}; diagnostics worker could not start: {error}"
                    )),
                ),
            }
        }
    };
    let filter = FilterPolicy::new(config.detailed, redact_private_locations);
    let ring = Ring::new(config.ring_capacity);
    let inner = Arc::new(Inner {
        file_status: RwLock::new(file_status),
        build: config.build,
        minimal_export_metadata: config.minimal_export_metadata,
        owner_only_file_permissions,
        filter: filter.clone(),
        ring: ring.clone(),
        writer: writer.clone(),
    });
    (
        Handle { inner },
        worker,
        DiagnosticsLayer {
            filter,
            redact_private_locations,
            ring,
            writer,
        },
    )
}

struct DiagnosticsLayer {
    filter: FilterPolicy,
    redact_private_locations: bool,
    ring: Arc<Ring>,
    writer: Writer,
}

impl<S> Layer<S> for DiagnosticsLayer
where
    S: Subscriber + for<'lookup> LookupSpan<'lookup>,
{
    fn enabled(&self, metadata: &Metadata<'_>, _context: Context<'_, S>) -> bool {
        // The handshake TRACE sites have just a message, never packet fields or spans.
        if metadata.target() == "kuic::connection"
            && *metadata.level() == tracing::Level::TRACE
            && (!metadata.is_event()
                || metadata.fields().len() != 1
                || metadata.fields().field("message").is_none())
        {
            return false;
        }
        self.filter.allows(metadata.level(), metadata.target())
    }

    fn on_new_span(
        &self,
        attributes: &tracing::span::Attributes<'_>,
        id: &tracing::span::Id,
        context: Context<'_, S>,
    ) {
        if attributes.metadata().target() == kuic::DRIVER
            && attributes.metadata().name() == "drive"
            && let Some(span) = context.span(id)
        {
            let mut drive = kuic::DriveId::default();
            attributes.record(&mut drive);
            span.extensions_mut().insert(drive);
        }
        if attributes.metadata().target() == "moqcast_diagnostics::media"
            && let Some(span) = context.span(id)
        {
            let mut media_id = media::MediaId::default();
            attributes.record(&mut media_id);
            span.extensions_mut().insert(media_id);
        }
        if self.filter.detailed()
            && filter::quic_detail_target(attributes.metadata().target())
            && let Some(span) = context.span(id)
        {
            let mut fields = quic_context::Fields::default();
            attributes.record(&mut fields);
            span.extensions_mut().insert(fields);
        }
    }

    fn on_record(
        &self,
        id: &tracing::span::Id,
        values: &tracing::span::Record<'_>,
        context: Context<'_, S>,
    ) {
        if let Some(span) = context.span(id)
            && let Some(fields) = span.extensions_mut().get_mut::<quic_context::Fields>()
        {
            values.record(fields);
        }
    }

    fn on_event(&self, event: &Event<'_>, context: Context<'_, S>) {
        // The locked capture driver reports the opened Sink name as a typed field
        // after demand opens the encoder. Do not collect the device label or probe events.
        let metadata = event.metadata();
        let fields = metadata.fields();
        let opened = metadata.target() == "moq_video::encode::producer"
            && fields.field("device").is_some()
            && fields.field("encoder").is_some();
        let published = metadata.target() == "moq_video::encode::producer"
            && fields.field("published_codec").is_some();
        let decoded = metadata.target() == "moq_video::decode::consumer"
            && fields.field("first_decoded_output").is_some();
        let decoder_fallback = metadata.target() == "moq_video::decode::backend"
            && fields.field("decoder").is_some()
            && fields.field("refused").is_some();
        let encoder_fallback = metadata.target() == "moq_video::encode::backend"
            && fields.field("encoder").is_some()
            && fields.field("refused").is_some();
        let startup_fallback = fields.field("fallback_reason").is_some()
            && matches!(
                metadata.target(),
                "moq_video::encode::producer"
                    | "moq_video::encode::encoder"
                    | "moq_video::decode::backend"
            );
        let watch =
            decoded || decoder_fallback || (startup_fallback && fields.field("decoder").is_some());
        if (opened
            || published
            || decoded
            || decoder_fallback
            || encoder_fallback
            || startup_fallback)
            && let Some(scope) = context.event_scope(event)
            && let Some(id) = scope
                .filter(|s| s.name() == if watch { "decoder_open" } else { "publication" })
                .find_map(|s| s.extensions().get::<media::MediaId>().map(|id| id.0))
        {
            if published || decoded {
                let mut output = media::FirstOutput::default();
                event.record(&mut output);
                output.apply(id, watch);
            } else if opened {
                event.record(&mut media::MediaEncoder(id));
            } else if startup_fallback {
                let mut fallback = media::Fallback::default();
                event.record(&mut fallback);
                if let Some(reason) = fallback.0 {
                    media::codec_fallback(id, watch, reason);
                }
            } else {
                media::codec_fallback(id, watch, "hardware_candidates_refused");
            }
        }
        // The log bridge stores the original target in fields; static metadata
        // only says "log". Apply the same policy to the recovered source target.
        let normalized = event.normalized_metadata();
        let metadata = normalized.as_ref().unwrap_or_else(|| event.metadata());
        if !self.filter.allows(metadata.level(), metadata.target()) {
            return;
        }
        let entry = if kuic::handles(metadata.target()) {
            let Some(rendered) = kuic::render(event, metadata, context) else {
                return;
            };
            make_entry(metadata, rendered)
        } else {
            let detailed = self.filter.detailed();
            let span_context = if detailed && filter::quic_detail_target(metadata.target()) {
                quic_context::render(event, context)
            } else {
                String::new()
            };
            format_event(
                event,
                self.redact_private_locations,
                detailed,
                &span_context,
            )
        };
        self.ring.push(entry.clone());
        if entry.level == LogLevel::Debug {
            self.writer.write_detail(entry.line.as_bytes());
        } else {
            self.writer.write_line(entry.line.as_bytes());
        }
    }

    fn max_level_hint(&self) -> Option<tracing::level_filters::LevelFilter> {
        Some(tracing::level_filters::LevelFilter::TRACE)
    }
}

fn format_event(
    event: &Event<'_>,
    redact_private_locations: bool,
    detailed: bool,
    span_context: &str,
) -> Entry {
    let normalized = event.normalized_metadata();
    let metadata = normalized.as_ref().unwrap_or_else(|| event.metadata());
    let network_details = detailed
        && (filter::quic_detail_target(metadata.target())
            || filter::mdns_detail_target(metadata.target())
            || filter::transport_detail_target(metadata.target())
            || [
                "moqcast_macos::network",
                "moqcast_windows::session",
                "moqcast_windows::runtime",
                "moq_cast_desktop::network",
                "moq_cast_desktop::runtime",
            ]
            .iter()
            .any(|prefix| target_matches(metadata.target(), prefix)));
    let rendered = if opaque_dependency_target(metadata.target()) && !network_details {
        "dependency warning details omitted".to_owned()
    } else {
        // Detailed LAN diagnosis needs the actual endpoint and error, including on
        // platforms whose normal log policy hides private network locations.
        let mut visitor = EventVisitor::new(
            metadata.target(),
            redact_private_locations && !network_details,
        );
        if network_details {
            visitor.redact_location_fields = false;
        }
        event.record(&mut visitor);
        let message = visitor
            .message
            .unwrap_or_else(|| bounded_text(metadata.name(), MAX_RENDERED_EVENT_BYTES));
        let mut rendered = BoundedText::new(MAX_RENDERED_EVENT_BYTES);
        let _ = rendered.write_str(&message);
        for (name, value) in visitor.fields {
            let _ = write!(rendered, " {name}={value}");
        }
        if !span_context.is_empty() {
            let _ = write!(rendered, " context={span_context}");
        }
        rendered.finish()
    };

    make_entry(metadata, rendered)
}

fn make_entry(metadata: &Metadata<'_>, rendered: String) -> Entry {
    let current = thread::current();
    let thread = bounded_text(
        &current
            .name()
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{:?}", current.id())),
        MAX_CONTEXT_BYTES,
    );
    let timestamp = OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .unwrap_or_else(|_| "1970-01-01T00:00:00Z".to_owned());
    let level = match *metadata.level() {
        tracing::Level::ERROR => LogLevel::Error,
        tracing::Level::WARN => LogLevel::Warn,
        tracing::Level::INFO => LogLevel::Info,
        tracing::Level::DEBUG | tracing::Level::TRACE => LogLevel::Debug,
    };
    let target = bounded_text(metadata.target(), MAX_CONTEXT_BYTES);
    let serialized = serde_json::to_string(&json!({
        "timestamp": timestamp,
        "level": metadata.level().as_str(),
        "target": target,
        "thread": thread,
        "event": rendered,
    }))
    .unwrap_or_else(|_| "{\"level\":\"ERROR\",\"event\":\"log formatting failed\"}".to_owned());
    let line = if serialized.len().saturating_add(1) <= MAX_LOG_LINE_BYTES {
        serialized + "\n"
    } else {
        "{\"level\":\"ERROR\",\"event\":\"log line exceeded bounded output\"}\n".to_owned()
    };
    Entry {
        timestamp,
        level,
        target,
        thread,
        event: rendered,
        line,
    }
}

struct EventVisitor {
    message: Option<String>,
    fields: BTreeMap<String, String>,
    transport: bool,
    redact_location_fields: bool,
    redact_private_locations: bool,
}

impl EventVisitor {
    fn new(target: &str, redact_private_locations: bool) -> Self {
        Self {
            message: None,
            fields: BTreeMap::new(),
            transport: matches!(
                target,
                "moq_tokio::client" | "moq_tokio::connection" | "moq_tokio::server"
            ),
            redact_location_fields: target_matches(target, "moq_tokio"),
            redact_private_locations,
        }
    }

    fn record_value(&mut self, field: &Field, value: String) {
        let name = field.name();
        let value = if self.transport && name == "err" {
            if !self.redact_location_fields && kuic::safe_status(&value) {
                value
            } else {
                "[REDACTED]".to_owned()
            }
        } else if self.transport && name == "peer" && !kuic::socket_url(&value) {
            "[LOCATION OMITTED]".to_owned()
        } else if self.redact_private_locations
            && matches!(name, "message" | "error" | "issue" | "reason")
        {
            sanitize_free_text(&value)
        } else {
            value
        };
        if name == "message" {
            self.message = Some(value);
        } else {
            self.fields.insert(name.to_owned(), value);
        }
    }

    fn record_redacted(&mut self, field: &Field) -> bool {
        let name = field.name().to_ascii_lowercase();
        let value = if sensitive_field(&name)
            || (self.redact_private_locations && private_key_field(&name))
        {
            Some("[REDACTED]")
        } else if (self.transport && matches!(name.as_str(), "path" | "uri" | "url"))
            || (self.redact_private_locations && location_field(&name))
            || (self.redact_location_fields && matches!(name.as_str(), "url" | "uri"))
        {
            Some("[LOCATION OMITTED]")
        } else {
            None
        };
        if let Some(value) = value {
            self.record_value(field, value.to_owned());
            true
        } else {
            false
        }
    }
}

impl Visit for EventVisitor {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        if self.record_redacted(field) {
            return;
        }
        let mut rendered = BoundedText::new(MAX_RENDERED_EVENT_BYTES);
        let _ = write!(rendered, "{value:?}");
        self.record_value(field, rendered.finish());
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if self.record_redacted(field) {
            return;
        }
        self.record_value(field, bounded_text(value, MAX_RENDERED_EVENT_BYTES));
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        if self.record_redacted(field) {
            return;
        }
        self.record_value(field, value.to_string());
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        if self.record_redacted(field) {
            return;
        }
        self.record_value(field, value.to_string());
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        if self.record_redacted(field) {
            return;
        }
        self.record_value(field, value.to_string());
    }

    fn record_error(&mut self, field: &Field, value: &(dyn std::error::Error + 'static)) {
        if self.record_redacted(field) {
            return;
        }
        let mut rendered = BoundedText::new(MAX_RENDERED_EVENT_BYTES);
        let _ = write!(rendered, "{value}");
        self.record_value(field, rendered.finish());
    }
}

fn sensitive_field(name: &str) -> bool {
    matches!(
        name,
        "authorization"
            | "cookie"
            | "credential"
            | "fingerprint"
            | "password"
            | "secret"
            | "tls_fingerprint"
            | "token"
    )
}

fn private_key_field(name: &str) -> bool {
    matches!(name, "key" | "private_key" | "tls_key")
}

fn location_field(name: &str) -> bool {
    matches!(
        name,
        "addr"
            | "address"
            | "broadcast"
            | "broadcast_path"
            | "device"
            | "device_name"
            | "display"
            | "endpoint"
            | "host"
            | "hostname"
            | "label"
            | "local_addr"
            | "media_path"
            | "path"
            | "peer"
            | "peer_id"
            | "remote_addr"
            | "selection"
            | "source"
            | "track"
            | "uri"
            | "url"
            | "window"
            | "window_title"
    )
}

// Authorization may have a scheme between the key and its credential.
#[derive(Clone, Copy)]
enum PendingSecret {
    Value,
    Authorization,
}

impl PendingSecret {
    fn for_key(key: &str) -> Self {
        if key == "authorization" {
            Self::Authorization
        } else {
            Self::Value
        }
    }

    fn skips(self, token: &str) -> bool {
        matches!(token, "=" | ":")
            || sensitive_value_qualifier(token)
            || matches!(self, Self::Authorization)
                && authorization_scheme(token.strip_prefix(['=', ':']).unwrap_or(token))
    }
}

fn authorization_scheme(token: &str) -> bool {
    let token = token.trim_matches(['\'', '"', ',', ';']);
    token.eq_ignore_ascii_case("bearer") || token.eq_ignore_ascii_case("basic")
}

fn sanitize_free_text(value: &str) -> String {
    let mut sanitized = Vec::new();
    let mut pending: Option<PendingSecret> = None;
    for token in value.split_whitespace() {
        // A new field (with or without a delimiter) owns the next value.
        if let Some((replacement, next)) = redact_assignment(token) {
            sanitized.push(replacement);
            pending = next;
        } else if let Some(key) = bare_sensitive_key(token) {
            sanitized.push(format!("{key}=[REDACTED]"));
            pending = Some(PendingSecret::for_key(&key));
        } else if let Some(secret) = pending {
            if secret.skips(token) {
                sanitized.push(token.to_owned());
            } else {
                sanitized.push("[REDACTED]".to_owned());
                pending = None;
            }
        } else if contains_location(token) {
            sanitized.push("[LOCATION OMITTED]".to_owned());
        } else {
            sanitized.push(token.to_owned());
        }
    }
    sanitized.join(" ")
}

fn redact_assignment(token: &str) -> Option<(String, Option<PendingSecret>)> {
    let delimiter = token.find(['=', ':'])?;
    let key = token[..delimiter]
        .trim_matches(|character: char| !character.is_ascii_alphanumeric() && character != '_')
        .to_ascii_lowercase();
    if sensitive_field(&key) || private_key_field(&key) {
        let value = &token[delimiter + 1..];
        let pending = (value.is_empty()
            || matches!(value, "\"" | "'")
            || key == "authorization" && authorization_scheme(value))
        .then(|| PendingSecret::for_key(&key));
        return Some((format!("{key}=[REDACTED]"), pending));
    }
    location_field(&key).then(|| (format!("{key}=[LOCATION OMITTED]"), None))
}

fn bare_sensitive_key(token: &str) -> Option<String> {
    let key = token
        .trim_matches(|character: char| !character.is_ascii_alphanumeric() && character != '_')
        .to_ascii_lowercase();
    (sensitive_field(&key) || private_key_field(&key)).then_some(key)
}

fn sensitive_value_qualifier(token: &str) -> bool {
    matches!(
        token
            .trim_matches(|character: char| !character.is_ascii_alphanumeric())
            .to_ascii_lowercase()
            .as_str(),
        "is" | "mismatch" | "value"
    )
}

fn contains_location(token: &str) -> bool {
    let token = token.trim_matches(|character: char| {
        matches!(
            character,
            ',' | '.' | ';' | '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>' | '"' | '\''
        )
    });
    let bytes = token.as_bytes();
    token.contains("://")
        || token.contains("/.cluster/")
        || token.contains("moqcast.screen/")
        || token.starts_with('/')
        || token.starts_with("~/")
        || token.starts_with("\\\\")
        || (bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'/' | b'\\'))
        || token.ends_with(".local")
        || token.contains(".local:")
        || IpAddr::from_str(token).is_ok()
        || SocketAddr::from_str(token).is_ok()
}

fn opaque_dependency_target(target: &str) -> bool {
    target_matches(target, "mdns_sd")
}

fn target_matches(target: &str, prefix: &str) -> bool {
    target == prefix
        || target
            .strip_prefix(prefix)
            .is_some_and(|suffix| suffix.starts_with("::"))
}

struct BoundedText {
    value: String,
    max_bytes: usize,
    truncated: bool,
}

impl BoundedText {
    fn new(max_bytes: usize) -> Self {
        Self {
            value: String::with_capacity(max_bytes.min(1024)),
            max_bytes,
            truncated: false,
        }
    }

    fn finish(mut self) -> String {
        if self.truncated {
            while self.value.len().saturating_add(TRUNCATED_SUFFIX.len()) > self.max_bytes {
                self.value.pop();
            }
            self.value.push_str(TRUNCATED_SUFFIX);
        }
        self.value
    }

    fn push_fragment(&mut self, fragment: &str) {
        if self.truncated {
            return;
        }
        if self.value.len().saturating_add(fragment.len()) <= self.max_bytes {
            self.value.push_str(fragment);
        } else {
            self.truncated = true;
        }
    }
}

impl fmt::Write for BoundedText {
    fn write_str(&mut self, value: &str) -> fmt::Result {
        for character in value.chars() {
            match character {
                '\r' => self.push_fragment("\\r"),
                '\n' => self.push_fragment("\\n"),
                character => {
                    let mut encoded = [0; 4];
                    self.push_fragment(character.encode_utf8(&mut encoded));
                }
            }
            if self.truncated {
                break;
            }
        }
        Ok(())
    }
}

fn bounded_text(value: &str, max_bytes: usize) -> String {
    let mut rendered = BoundedText::new(max_bytes);
    let _ = rendered.write_str(value);
    rendered.finish()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use tempfile::tempdir;
    use tracing_subscriber::prelude::*;

    use super::*;

    fn config(directory: &Path) -> Config {
        Config::new(Paths::for_test(directory), BuildInfo::new("test"))
            .with_stderr(false)
            .with_private_location_redaction()
            .with_test_limits(1_024, 5, 8, 8)
    }

    fn log_dir(handle: &Handle) -> PathBuf {
        handle
            .file_status()
            .directory()
            .expect("test file diagnostics are available")
            .to_owned()
    }

    #[test]
    fn bandwidth_details_follow_mode_and_survive_export() {
        use std::io::Read as _;
        let directory = tempdir().unwrap();
        let cfg = Config::new(Paths::for_test(directory.path()), BuildInfo::new("test"))
            .with_stderr(false)
            .with_private_location_redaction();
        let (handle, worker, layer) = build(cfg);
        let subscriber = Registry::default().with(layer);
        tracing::subscriber::with_default(subscriber, || {
            let emit = || {
                tracing::debug!(target: "moqcast_macos::bandwidth", stage = "bandwidth",
                    direction = "outbound", peer_id = "fixture", generation = 7_u64, epoch = 2_u64,
                    send_bps = ?Some(1_250_000_u64), recv_bps = ?None::<u64>, "connection bandwidth estimate");
                tracing::debug!(target: "moqcast_windows::bandwidth", stage = "bandwidth",
                    direction = "inbound", inbound_id = 3_u64, send_bps = ?Some(0_u64),
                    recv_bps = ?Some(2_500_000_u64), "unattributed connection bandwidth estimate");
                tracing::debug!(target: "moq_cast_desktop::bandwidth", stage = "bandwidth",
                    direction = "outbound", peer_id = "fixture", generation = 8_u64, epoch = 1_u64,
                    send_bps = ?None::<u64>, recv_bps = ?None::<u64>, "connection bandwidth estimate");
            };
            emit();
            assert!(handle.snapshot().entries().is_empty());
            handle.set_detailed(true);
            emit();
            assert_eq!(handle.snapshot().entries().len(), 3);
            handle.set_detailed(false);
            emit();
            assert_eq!(handle.snapshot().entries().len(), 3);
        });
        let destination = directory.path().join("bandwidth.zip");
        handle.export(ExportRequest::new(&destination)).unwrap();
        let mut archive = zip::ZipArchive::new(fs::File::open(destination).unwrap()).unwrap();
        let mut text = String::new();
        archive
            .by_name("moqcast-detail.log")
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(text.lines().count(), 3);
        for field in [
            "generation",
            "epoch",
            "inbound_id",
            "send_bps",
            "recv_bps",
            "1250000",
            "2500000",
            "None",
        ] {
            assert!(text.contains(field), "missing {field}");
        }
        let inbound = text
            .lines()
            .find(|line| line.contains("unattributed"))
            .unwrap();
        assert!(!inbound.contains("peer_id"));
        assert_eq!(handle.dropped_count(), 0);
        drop(worker);
    }

    #[test]
    fn mdns_log_bridge_preserves_receive_parse_cache_and_resolve_evidence() {
        use std::io::Read as _;

        for strict in [false, true] {
            let directory = tempdir().unwrap();
            let mut cfg = Config::new(Paths::for_test(directory.path()), BuildInfo::new("test"))
                .with_stderr(false);
            if strict {
                cfg = cfg.with_private_location_redaction();
            }
            let (handle, worker, layer) = build(cfg);
            let subscriber = Registry::default().with(layer);
            tracing::subscriber::with_default(subscriber, || {
                let emit = || {
                    for (target, level, message) in [
                        (
                            "mdns_sd::service_daemon",
                            tracing_log::log::Level::Debug,
                            "handle_read: 200 bytes from 192.0.2.1 on if_index 7: response (0 questions 1 answers 0 authorities 6 additionals)",
                        ),
                        (
                            "mdns_sd::dns_parser",
                            tracing_log::log::Level::Trace,
                            "read_rr_records: PTR _moqcast._sub._moq._udp.local.",
                        ),
                        (
                            "mdns_sd::dns_cache",
                            tracing_log::log::Level::Trace,
                            "add_or_update: dropping new record not for us: _moqcast._sub._moq._udp.local. (type PTR)",
                        ),
                        (
                            "mdns_sd::service_daemon",
                            tracing_log::log::Level::Debug,
                            "sent service resolved: fixture._moq._udp.local.",
                        ),
                        (
                            "mdns_sd::dns_cache_extra",
                            tracing_log::log::Level::Trace,
                            "unrelated target",
                        ),
                        (
                            "unrelated_dependency",
                            tracing_log::log::Level::Debug,
                            "unrelated debug",
                        ),
                    ] {
                        tracing_log::format_trace(
                            &tracing_log::log::Record::builder()
                                .target(target)
                                .level(level)
                                .args(format_args!("{message}"))
                                .build(),
                        )
                        .unwrap();
                    }
                };
                emit();
                assert!(handle.snapshot().entries().is_empty());
                handle.set_detailed(true);
                emit();
                assert_eq!(
                    handle.snapshot().entries().len(),
                    4,
                    "mDNS evidence was filtered before storage"
                );
                handle.set_detailed(false);
                emit();
                assert_eq!(handle.snapshot().entries().len(), 4);
            });
            let entries = handle.snapshot();
            assert_eq!(entries.entries()[0].target(), "mdns_sd::service_daemon");
            assert_eq!(entries.entries()[2].target(), "mdns_sd::dns_cache");
            let destination = directory.path().join("mdns.zip");
            handle.export(ExportRequest::new(&destination)).unwrap();
            let mut archive = zip::ZipArchive::new(fs::File::open(destination).unwrap()).unwrap();
            let mut file = String::new();
            archive
                .by_name("moqcast-detail.log")
                .unwrap()
                .read_to_string(&mut file)
                .unwrap();
            assert_eq!(file.lines().count(), 4);
            for expected in [
                "192.0.2.1",
                "1 answers",
                "6 additionals",
                "read_rr_records",
                "dropping new record not for us",
                "sent service resolved",
            ] {
                assert!(
                    file.contains(expected),
                    "missing {expected}, strict={strict}"
                );
            }
            assert!(!file.contains("unrelated"));
            assert!(!file.contains("details omitted"));
            let mut environment = String::new();
            archive
                .by_name("environment.txt")
                .unwrap()
                .read_to_string(&mut environment)
                .unwrap();
            assert!(environment.contains("detailed=off"));
            assert_eq!(handle.dropped_count(), 0);
            drop(worker);
        }
    }

    #[test]
    fn detailed_network_logs_preserve_errors_and_endpoints_in_ring_and_file() {
        for strict in [false, true] {
            let directory = tempdir().unwrap();
            let mut cfg = Config::new(Paths::for_test(directory.path()), BuildInfo::new("test"))
                .with_stderr(false)
                .with_detailed(true);
            if strict {
                cfg = cfg.with_private_location_redaction();
            }
            let (handle, worker, layer) = build(cfg);
            let subscriber = Registry::default().with(layer);
            tracing::subscriber::with_default(subscriber, || {
                tracing::debug!(target: "moq_tokio::server", err = "TLS handshake: certificate rejected at 192.0.2.1:443",
                    "failed to accept session");
                tracing::debug!(target: "moq_tokio::connection", peer = "moqt://[2001:db8::1]:443/", err = "timed out", "address unreachable");
                for target_index in 0..3 {
                    match target_index {
                        0 => {
                            tracing::debug!(target: "moqcast_macos::network::session", peer_id = "test-peer", error = "dial 192.0.2.1:443 failed", "candidate failed")
                        }
                        1 => {
                            tracing::debug!(target: "moqcast_windows::session", peer_id = "test-peer", error = "dial 192.0.2.1:443 failed", "candidate failed")
                        }
                        _ => {
                            tracing::debug!(target: "moq_cast_desktop::runtime::supervisor", peer_id = "test-peer", error = "dial 192.0.2.1:443 failed", "candidate failed")
                        }
                    }
                }
                handle.set_detailed(false);
                tracing::debug!(target: "moq_tokio::connection", "not enabled after toggle");
            });
            drop(worker);
            assert_eq!(handle.snapshot().entries().len(), 5);
            let file = fs::read_to_string(log_dir(&handle).join("moqcast-detail.log")).unwrap();
            for expected in [
                "TLS handshake: certificate rejected at 192.0.2.1:443",
                "moqt://[2001:db8::1]:443/",
                "timed out",
                "test-peer",
                "dial 192.0.2.1:443 failed",
            ] {
                assert!(file.contains(expected), "missing {expected}");
            }
            assert!(!file.contains("not enabled after toggle"));
        }
    }

    #[test]
    fn utf8_cjk_event_is_flushed_on_shutdown() {
        let directory = tempdir().unwrap();
        let (handle, worker, layer) = build(config(directory.path()));
        let subscriber = Registry::default().with(layer);
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!(target: "moqcast_diagnostics::tests", event = "屏幕共享", "中文日志");
        });
        drop(worker);

        let log = fs::read_to_string(log_dir(&handle).join("moqcast.log")).unwrap();
        assert!(log.contains("中文日志"));
        assert!(log.contains("屏幕共享"));
        assert_eq!(handle.snapshot().entries().len(), 1);
    }

    #[test]
    fn sensitive_identity_and_location_fields_are_redacted_before_ring_and_file() {
        let directory = tempdir().unwrap();
        let (handle, worker, layer) = build(config(directory.path()));
        let subscriber = Registry::default().with(layer);
        tracing::subscriber::with_default(subscriber, || {
            tracing::warn!(
                target: "moqcast_diagnostics::tests",
                credential = "lan-proof",
                fingerprint = "full-fingerprint",
                private_key = "private-key-material",
                peer_id = "peer-a",
                broadcast = "moqcast.screen/peer-a",
                window_title = "Private document",
                "authorization rejected"
            );
        });
        drop(worker);

        let snapshot = handle.snapshot();
        let entry = &snapshot.entries()[0];
        assert!(entry.event().contains("credential=[REDACTED]"));
        assert!(entry.event().contains("fingerprint=[REDACTED]"));
        assert!(entry.event().contains("private_key=[REDACTED]"));
        assert!(entry.event().contains("peer_id=[LOCATION OMITTED]"));
        assert!(entry.event().contains("broadcast=[LOCATION OMITTED]"));
        assert!(entry.event().contains("window_title=[LOCATION OMITTED]"));
        assert!(!entry.line().contains("lan-proof"));
        assert!(!entry.line().contains("full-fingerprint"));
        assert!(!entry.line().contains("private-key-material"));
    }

    #[test]
    fn connection_errors_keep_safe_context_without_location_details() {
        let directory = tempdir().unwrap();
        let (handle, worker, layer) = build(config(directory.path()));
        let subscriber = Registry::default().with(layer);
        let endpoint = "moqt://192.168.1.5:4443";
        let private_path = "/Users/person/Documents/private.txt";
        let error = format!("timed out connecting to {endpoint} while reading {private_path}");
        let credential_path = "/.cluster/private-lan-credential";
        tracing::subscriber::with_default(subscriber, || {
            tracing::warn!(
                target: "moqcast_diagnostics::tests",
                stage = "transport",
                error = %error,
                "mesh peer connection failed"
            );
            tracing::warn!(
                target: "moq_tokio::connection",
                peer = endpoint,
                error = %error,
                uri = credential_path,
                "native transport failed"
            );
        });
        drop(worker);

        let snapshot = handle.snapshot();
        assert_eq!(snapshot.entries().len(), 2);
        for entry in snapshot.entries() {
            assert!(entry.event().contains("error=timed out connecting to"));
            assert!(entry.event().contains("[LOCATION OMITTED]"));
            assert!(!entry.event().contains(endpoint));
            assert!(!entry.event().contains(private_path));
        }
        assert!(
            snapshot.entries()[1]
                .event()
                .contains("uri=[LOCATION OMITTED]")
        );
        let file = fs::read_to_string(log_dir(&handle).join("moqcast.log")).unwrap();
        assert!(file.contains("timed out connecting to"));
        assert!(file.contains("[LOCATION OMITTED]"));
        assert!(!file.contains(endpoint));
        assert!(!file.contains(private_path));
        assert!(!file.contains(credential_path));
    }

    #[test]
    fn private_free_text_assignments_are_redacted_without_losing_safe_context() {
        let directory = tempdir().unwrap();
        let (handle, worker, layer) = build(config(directory.path()));
        let subscriber = Registry::default().with(layer);
        tracing::subscriber::with_default(subscriber, || {
            tracing::warn!(
                target: "moqcast_macos::runtime",
                error = "connect failed credential=secret fingerprint:AA:BB path=/Users/person/Private.txt failed to open decoder; token abc fingerprint mismatch: deadbeef",
                "network stage failed"
            );
        });
        drop(worker);

        let event = handle.snapshot().entries()[0].event().to_owned();
        assert!(event.contains("connect failed"));
        assert!(event.contains("credential=[REDACTED]"));
        assert!(event.contains("fingerprint=[REDACTED]"));
        assert!(event.contains("path=[LOCATION OMITTED]"));
        assert!(event.contains("failed to open decoder"));
        for forbidden in ["secret", "AA:BB", "/Users/person", "abc", "deadbeef"] {
            assert!(!event.contains(forbidden));
        }
    }

    #[test]
    fn trusted_media_targets_keep_safe_diagnostics_with_private_fields_removed() {
        let directory = tempdir().unwrap();
        let (handle, worker, layer) = build(config(directory.path()));
        let subscriber = Registry::default().with(layer);
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!(
                target: "moq_video::capture",
                backend = "VideoToolbox",
                source = "window:private-id",
                "video decoder selected"
            );
            tracing::info!(
                target: "moq_audio::playback",
                codec = "Opus",
                sample_rate = 48_000_u64,
                channels = 2_u64,
                device = "Private AirPods",
                "audio output started"
            );
        });
        drop(worker);

        let snapshot = handle.snapshot();
        assert_eq!(snapshot.entries().len(), 2);
        assert!(
            snapshot.entries()[0]
                .event()
                .contains("backend=VideoToolbox")
        );
        assert!(
            snapshot.entries()[0]
                .event()
                .contains("source=[LOCATION OMITTED]")
        );
        assert!(snapshot.entries()[1].event().contains("codec=Opus"));
        assert!(snapshot.entries()[1].event().contains("sample_rate=48000"));
        assert!(snapshot.entries()[1].event().contains("channels=2"));
        assert!(
            snapshot.entries()[1]
                .event()
                .contains("device=[LOCATION OMITTED]")
        );
        let file = fs::read_to_string(log_dir(&handle).join("moqcast.log")).unwrap();
        assert!(!file.contains("private-id"));
        assert!(!file.contains("Private AirPods"));
    }

    #[test]
    fn private_location_redaction_is_opt_in() {
        let directory = tempdir().unwrap();
        let config = Config::new(Paths::for_test(directory.path()), BuildInfo::new("test"))
            .with_stderr(false)
            .with_test_limits(1_024, 5, 8, 8);
        let (handle, worker, layer) = build(config);
        let subscriber = Registry::default().with(layer);
        let endpoint = "moqt://192.168.1.5:4443";
        tracing::subscriber::with_default(subscriber, || {
            tracing::warn!(
                target: "moqcast_diagnostics::tests",
                endpoint,
                error = %format_args!("timed out connecting to {endpoint}"),
                "legacy desktop behavior"
            );
        });
        drop(worker);

        let event = handle.snapshot().entries()[0].event().to_owned();
        assert!(event.contains(endpoint));
        assert!(event.contains("error=timed out connecting to"));
    }

    #[test]
    fn mdns_sd_dependency_details_are_not_persisted() {
        let directory = tempdir().unwrap();
        let (handle, worker, layer) = build(config(directory.path()));
        let subscriber = Registry::default().with(layer);
        let credential = "private-lan-credential";
        tracing::subscriber::with_default(subscriber, || {
            tracing::warn!(
                target: "mdns_sd::service",
                record = %format_args!("TXT a={credential}"),
                "mDNS record rejected"
            );
        });
        drop(worker);

        let snapshot = handle.snapshot();
        assert_eq!(snapshot.entries().len(), 1);
        assert_eq!(
            snapshot.entries()[0].event(),
            "dependency warning details omitted"
        );
        let file = fs::read_to_string(log_dir(&handle).join("moqcast.log")).unwrap();
        assert!(!file.contains(credential));
    }

    #[test]
    fn file_initialization_failure_keeps_bounded_memory_diagnostics_active() {
        let directory = tempdir().unwrap();
        let blocking_file = directory.path().join("not-a-directory");
        fs::write(&blocking_file, "file").unwrap();
        let config = Config::new(
            Paths::for_test(blocking_file.join("logs")),
            BuildInfo::new("test"),
        )
        .with_stderr(false);
        let (handle, worker, layer) = build(config);
        assert!(matches!(handle.file_status(), FileStatus::Unavailable(_)));

        let subscriber = Registry::default().with(layer);
        tracing::subscriber::with_default(subscriber, || {
            tracing::warn!(target: "moqcast_diagnostics::tests", "memory fallback active");
        });
        assert_eq!(handle.snapshot().entries().len(), 1);
        assert!(matches!(
            handle.export(ExportRequest::new(directory.path().join("logs.zip"))),
            Err(ExportError::FileOutputUnavailable)
        ));

        drop(worker);
    }

    #[test]
    fn oversized_unicode_message_and_field_are_utf8_safe_and_bounded() {
        let directory = tempdir().unwrap();
        let (handle, worker, layer) = build(config(directory.path()));
        let subscriber = Registry::default().with(layer);
        let huge = "中文🙂\n".repeat(20_000);
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!(
                target: "moqcast_diagnostics::tests",
                detail = huge.as_str(),
                "{huge}"
            );
        });
        drop(worker);

        let snapshot = handle.snapshot();
        let entry = &snapshot.entries()[0];
        assert!(entry.event().ends_with(TRUNCATED_SUFFIX));
        assert!(entry.event().len() <= MAX_RENDERED_EVENT_BYTES);
        assert!(entry.line().len() <= MAX_LOG_LINE_BYTES);
        assert!(std::str::from_utf8(entry.event().as_bytes()).is_ok());
        assert!(std::str::from_utf8(entry.line().as_bytes()).is_ok());

        let file = fs::read(log_dir(&handle).join("moqcast.log")).unwrap();
        assert!(file.len() <= MAX_LOG_LINE_BYTES);
        assert!(std::str::from_utf8(&file).is_ok());
    }

    #[test]
    fn runtime_toggle_rebuilds_interest_and_captures_allowed_debug_events() {
        fn emit_debug() {
            tracing::debug!(target: "moqcast_diagnostics::tests", "runtime detail");
        }

        let directory = tempdir().unwrap();
        let (handle, worker, layer) = build(config(directory.path()));
        let subscriber = Registry::default().with(layer);
        tracing::subscriber::with_default(subscriber, || {
            emit_debug();
            assert!(handle.snapshot().entries().is_empty());
            handle.set_detailed(true);
            emit_debug();
        });
        drop(worker);

        let snapshot = handle.snapshot();
        assert_eq!(snapshot.entries().len(), 1);
        assert_eq!(snapshot.entries()[0].event(), "runtime detail");
    }

    #[test]
    fn export_barrier_includes_queued_event_without_dropping_worker_guard() {
        use std::io::Read as _;

        use zip::ZipArchive;

        let directory = tempdir().unwrap();
        let (handle, worker, layer) = build(config(directory.path()));
        let subscriber = Registry::default().with(layer);
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!(target: "moqcast_diagnostics::tests", "queued before export");
        });

        let destination = directory.path().join("export.zip");
        handle.export(ExportRequest::new(&destination)).unwrap();
        let mut archive = ZipArchive::new(fs::File::open(destination).unwrap()).unwrap();
        let mut log = String::new();
        archive
            .by_name("moqcast.log")
            .unwrap()
            .read_to_string(&mut log)
            .unwrap();
        assert!(log.contains("queued before export"));

        drop(worker);
    }

    #[test]
    fn minimal_export_policy_reaches_the_worker_archive() {
        use std::io::Read as _;

        use zip::ZipArchive;

        let directory = tempdir().unwrap();
        let build_info = BuildInfo::new("0.4.1-dev.3")
            .with_build_identity("macos-universal2")
            .with_source_identity("private-source-revision")
            .with_dependency_identity("private-dependency-revision")
            .with_os("macos-aarch64");
        let config = Config::new(Paths::for_test(directory.path()), build_info)
            .with_stderr(false)
            .with_minimal_export_metadata();
        let (handle, worker, layer) = build(config);
        let subscriber = Registry::default().with(layer);
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!(target: "moqcast_diagnostics::tests", "safe event");
        });

        let destination = directory.path().join("minimal.zip");
        handle.export(ExportRequest::new(&destination)).unwrap();
        let mut archive = ZipArchive::new(fs::File::open(destination).unwrap()).unwrap();
        let mut environment = String::new();
        archive
            .by_name("environment.txt")
            .unwrap()
            .read_to_string(&mut environment)
            .unwrap();
        assert!(environment.contains("app_version=0.4.1-dev.3"));
        assert!(!environment.contains("private-source-revision"));
        assert!(!environment.contains("private-dependency-revision"));
        assert!(!environment.contains("build_identity="));

        drop(worker);
    }

    #[test]
    fn manifest_has_no_network_or_upload_capability() {
        let manifest = include_str!("../Cargo.toml").to_ascii_lowercase();
        for forbidden in [
            "reqwest",
            "ureq",
            "hyper =",
            "http://",
            "https://",
            "upload",
            "telemetry",
            "tracing-appender",
        ] {
            assert!(!manifest.contains(forbidden), "found {forbidden}");
        }
    }
}

#[cfg(test)]
mod quic_tests;

#[cfg(test)]
mod retention_tests;

#[cfg(test)]
mod spaced_secret_tests {
    use super::*;

    use std::io::Read as _;
    #[test]
    fn regression_free_text_secret_is_absent_from_ring_disk_and_export() {
        let dir = tempfile::tempdir().unwrap();
        let (handle, worker, layer) = build(
            Config::new(Paths::for_test(dir.path()), BuildInfo::new("test"))
                .with_stderr(false)
                .with_private_location_redaction(),
        );
        let inputs = [
            "authorization: Bearer SAFE_FAKE_TOKEN",
            "authorization =Bearer SAFE_FAKE_SCHEME",
            "Authorization :bAsIc SAFE_FAKE_BASIC",
            "token= password SAFE_FAKE_PASSWORD",
            "token= authorization :Bearer SAFE_FAKE_CHAIN",
        ];
        tracing::subscriber::with_default(Registry::default().with(layer), || {
            for input in inputs {
                let error = format!("{input} after retry");
                tracing::warn!(target: "moqcast_macos::network", error, "handshake failed");
            }
            tracing::warn!(target: "moqcast_macos::network", error = "connection reset by peer", "connection ended");
        });
        let memory = handle
            .snapshot()
            .entries()
            .iter()
            .map(|e| e.event().to_owned())
            .collect::<Vec<_>>()
            .join("\n");
        let zip = dir.path().join("export.zip");
        handle.export(ExportRequest::new(&zip)).unwrap();
        let disk = fs::read_to_string(dir.path().join("moqcast.log")).unwrap();
        let mut archive = zip::ZipArchive::new(fs::File::open(zip).unwrap()).unwrap();
        let mut exported = String::new();
        archive
            .by_name("moqcast.log")
            .unwrap()
            .read_to_string(&mut exported)
            .unwrap();
        drop(worker);
        let leaks = [("ring", memory), ("disk", disk), ("export", exported)]
            .into_iter()
            .filter_map(|(name, text)| {
                assert_eq!(
                    text.matches("handshake failed").count(),
                    inputs.len(),
                    "{name}"
                );
                assert_eq!(text.matches("after retry").count(), inputs.len(), "{name}");
                assert!(
                    text.contains("connection reset by peer"),
                    "normal error changed in {name}"
                );
                text.contains("SAFE_FAKE_").then_some(name)
            })
            .collect::<Vec<_>>();
        assert!(leaks.is_empty(), "fake credential survives in: {leaks:?}");
    }
    #[test]
    fn control_compact_sensitive_value_and_ordinary_error() {
        assert_eq!(
            sanitize_free_text("token=SAFE_FAKE_TOKEN"),
            "token=[REDACTED]"
        );
        assert_eq!(
            sanitize_free_text("connection reset by peer"),
            "connection reset by peer"
        );
    }

    #[test]
    fn credentials_with_separators_and_schemes() {
        for input in [
            "token= FAKE_SECRET",
            "password: FAKE_SECRET",
            "TOKEN: 'FAKE_SECRET'",
            "token = FAKE_SECRET",
            "token : FAKE_SECRET",
            "Authorization=Basic FAKE_SECRET",
            "authorization= Bearer FAKE_SECRET",
            "authorization Basic FAKE_SECRET",
            "token=\"FAKE_SECRET\"",
            "token= \"FAKE_SECRET\"",
            "token=FAKE_SECRET password: FAKE_OTHER",
            "token= password: FAKE_OTHER",
            "Authorization: bEaReR FAKE_SECRET",
            "authorization =Bearer FAKE_SECRET",
            "authorization :Basic FAKE_SECRET",
            "token= password FAKE_SECRET",
            "token= authorization :Bearer FAKE_SECRET",
        ] {
            assert!(!sanitize_free_text(input).contains("FAKE_"), "{input}");
        }
        assert_eq!(sanitize_free_text("token="), "token=[REDACTED]");
        assert_eq!(sanitize_free_text("password:"), "password=[REDACTED]");
        assert_eq!(
            sanitize_free_text("token=\"\" connection reset by peer"),
            "token=[REDACTED] connection reset by peer"
        );
        assert_eq!(
            sanitize_free_text("password='' connection reset by peer"),
            "password=[REDACTED] connection reset by peer"
        );
    }
}
