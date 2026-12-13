//! The SDK mixes handshake events with packet dumps, peer input and local file
//! paths. Only carry known event labels and typed endpoints into diagnostics.

use super::*;

pub(super) const DRIVER: &str = "moq_tokio::quic::driver::connection";

pub(super) fn handles(target: &str) -> bool {
    target_matches(target, "kuic")
        || target_matches(target, "kuic_sock")
        || matches!(
            target,
            DRIVER | "moq_tokio::quic::backend" | "moq_tokio::accept"
        )
}

// SDK error chains can contain arbitrary peer text. Keep known status labels
// and an optional socket address, never the remainder of an unknown chain.
pub(super) fn safe_status(value: &str) -> bool {
    let status = match value.rsplit_once(" at ") {
        Some((status, addr)) if addr.parse::<SocketAddr>().is_ok() => status,
        _ => value,
    };
    matches!(
        status,
        "timed out"
            | "connection refused"
            | "connection reset by peer"
            | "address unreachable"
            | "TLS handshake: certificate rejected"
    )
}

pub(super) fn socket_url(value: &str) -> bool {
    matches!(value.strip_suffix('/').unwrap_or(value).split_once("://"),
        Some(("moqt" | "moql" | "https", addr)) if addr.parse::<SocketAddr>().is_ok())
}

#[derive(Default)]
pub(super) struct DriveId(Option<usize>);

impl Visit for DriveId {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        if field.name() == "id" {
            self.0 = bounded(value).parse().ok();
        }
    }
}

fn bounded(value: &dyn fmt::Debug) -> String {
    let mut text = BoundedText::new(128);
    let _ = write!(text, "{value:?}");
    text.finish()
}

#[derive(Default)]
struct Fields {
    message: String,
    endpoint: Option<String>,
    wanted: Option<u64>,
    granted: Option<u64>,
}

impl Visit for Fields {
    fn record_u64(&mut self, field: &Field, value: u64) {
        match field.name() {
            "wanted" => self.wanted = Some(value),
            "granted" => self.granted = Some(value),
            _ => {}
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        if field.name() == "message" {
            self.message = bounded(value);
        } else if matches!(field.name(), "peer" | "ip") {
            self.record_str(field, &bounded(value));
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        match field.name() {
            "message" => self.message = bounded_text(value, 128),
            "ip" if value.parse::<SocketAddr>().is_ok() => {
                self.endpoint = Some(format!("ip={value}"))
            }
            "peer" if socket_url(value) => self.endpoint = Some(format!("peer={value}")),
            _ => {}
        }
    }
}

pub(super) fn render<S>(
    event: &Event<'_>,
    metadata: &Metadata<'_>,
    context: Context<'_, S>,
) -> Option<String>
where
    S: Subscriber + for<'lookup> LookupSpan<'lookup>,
{
    let mut fields = Fields::default();
    event.record(&mut fields);
    let message = fields.message.as_str();
    let label = match (metadata.target(), message) {
        ("kuic::endpoint", m) if m.starts_with("sending stateless reset for ") => {
            if let Some((_, addr)) = m.rsplit_once(" to ")
                && addr.parse::<SocketAddr>().is_ok()
            {
                fields.endpoint = Some(format!("ip={addr}"));
            }
            "sending stateless reset"
        }
        (
            "kuic::connection",
            "handshake ongoing"
            | "handshake confirmed"
            | "established"
            | "connection closed"
            | "got stateless reset"
            | "failed to authenticate packet"
            | "path validation failed"
            | "discarding Initial with invalid retry token"
            | "PTO expired while unset",
        )
        | (
            "kuic::endpoint",
            "refusing connection"
            | "rejecting invalid retry token"
            | "dropping initial that fails authentication"
            | "duplicate reset token"
            | "unknown connection drained",
        )
        | (
            "moq_tokio::quic::backend",
            "connecting"
            | "accepting"
            | "accepted"
            | "performing insecure HTTP request for certificate",
        )
        | ("moq_tokio::accept", "dropped a connection before accepting it")
        | (DRIVER, "no route to the peer") => message,
        ("kuic::endpoint", m) if m.starts_with("handshake failed:") => "handshake failed",
        ("kuic::connection", m) if m.starts_with("closing connection due to transport error:") => {
            "closing connection due to transport error"
        }
        ("kuic::connection", m) if m.starts_with("illegal packet:") => "illegal packet",
        ("kuic_sock::bind", m)
            if m.starts_with("UDP receive buffer is smaller than requested;") =>
        {
            "UDP receive buffer is smaller than requested"
        }
        ("kuic_sock::bind", m) if m.starts_with("UDP send buffer is smaller than requested;") => {
            "UDP send buffer is smaller than requested"
        }
        (
            "kuic_sock::bind",
            "failed to set the UDP receive buffer size" | "failed to set the UDP send buffer size",
        )
        | ("moq_tokio::accept", "accept failed; the listener is not serving new connections")
        | (
            "kuic::endpoint",
            "dropping initial: the server's TLS provider lacks TLS13_AES_128_GCM_SHA256"
            | "dropping initial: the server's TLS provider lacks TLS13_AES_256_GCM_SHA384",
        ) => message,
        (DRIVER, m) if m.starts_with("I/O error:") => "I/O error",
        (_, _) if *metadata.level() <= tracing::Level::WARN => "dependency warning details omitted",
        _ => return None,
    };
    let mut output = label.to_owned();
    if metadata.target() == "kuic_sock::bind"
        && let (Some(wanted), Some(granted)) = (fields.wanted, fields.granted)
    {
        let _ = write!(output, " wanted={wanted} granted={granted}");
    }
    if *metadata.level() == tracing::Level::DEBUG
        && let Some(endpoint) = fields.endpoint
    {
        let _ = write!(output, " {endpoint}");
    }
    if matches!(
        *metadata.level(),
        tracing::Level::DEBUG | tracing::Level::TRACE
    ) && let Some(scope) = context.event_scope(event)
        && let Some(id) = scope
            .filter_map(|span| span.extensions().get::<DriveId>()?.0)
            .next()
    {
        let _ = write!(output, " context=drive{{id={id}}}");
    }
    Some(output)
}
