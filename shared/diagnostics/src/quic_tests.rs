use super::*;
use std::io::Read as _;
use tempfile::tempdir;

fn exported_log(handle: &Handle, path: &Path) -> String {
    handle.export(ExportRequest::new(path)).unwrap();
    let mut archive = zip::ZipArchive::new(fs::File::open(path).unwrap()).unwrap();
    let mut log = String::new();
    for name in ["moqcast.log", "moqcast-detail.log"] {
        archive
            .by_name(name)
            .unwrap()
            .read_to_string(&mut log)
            .unwrap();
    }
    log
}

#[test]
fn quic_details_toggle_and_export_on_both_platform_policies() {
    for strict in [false, true] {
        let directory = tempdir().unwrap();
        let mut config = Config::new(Paths::for_test(directory.path()), BuildInfo::new("test"))
            .with_stderr(false);
        if strict {
            config = config.with_private_location_redaction();
        }
        let (handle, worker, layer) = build(config);
        let subscriber = Registry::default().with(layer);
        tracing::subscriber::with_default(subscriber, || {
            // Reuse these callsites across runtime toggles, including an off transition.
            let emit = || {
                tracing::debug!(target: "moq_noq::endpoint", "endpoint-debug");
                tracing::trace!(target: "moq_noq::connection", "driver-trace");
                tracing::trace!(target: "moq_noq_proto::endpoint", id = 9, network_path = "192.0.2.1:4433", "initial-trace");
                tracing::trace!(target: "moq_noq_proto::connection", "tls-trace");
                tracing::trace!(target: "moq_noq_proto::connection::packet_builder", "packet-trace");
                tracing::debug!(target: "moq_noq_udp", error = "sendmsg failure", "udp-debug");
                tracing::debug!(target: "moq_noq_udp::imp", "udp-impl-debug");
                tracing::trace!(target: "moq_noq_proto::connection_extra", "unrelated-prefix");
                tracing::trace!(target: "moq_noq_proto::crypto", "unrelated-module");
                tracing::debug!(target: "unrelated_dependency", "unrelated-debug");
            };
            emit();
            assert!(handle.snapshot().entries().is_empty());
            handle.set_detailed(true);
            emit();
            assert_eq!(handle.snapshot().entries().len(), 7);
            handle.set_detailed(false);
            emit();
            assert_eq!(handle.snapshot().entries().len(), 7);
        });
        let log = exported_log(&handle, &directory.path().join("export.zip"));
        for marker in [
            "endpoint-debug",
            "driver-trace",
            "initial-trace",
            "tls-trace",
            "packet-trace",
            "udp-debug",
            "udp-impl-debug",
            "192.0.2.1:4433",
            "sendmsg failure",
        ] {
            assert!(log.contains(marker), "missing {marker}, strict={strict}");
        }
        assert!(!log.contains("unrelated-"));
        let initial: serde_json::Value = log
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .find(|entry| entry["event"].as_str().unwrap().contains("initial-trace"))
            .unwrap();
        assert_eq!(initial["level"], "TRACE");
        assert_eq!(handle.dropped_count(), 0);
        drop(worker);
    }
}

#[test]
fn quic_span_context_tracks_records_explicit_parent_and_does_not_leak() {
    let directory = tempdir().unwrap();
    let (handle, worker, layer) = build(
        Config::new(Paths::for_test(directory.path()), BuildInfo::new("test"))
            .with_stderr(false)
            .with_private_location_redaction()
            .with_detailed(true),
    );
    tracing::subscriber::with_default(Registry::default().with(layer), || {
        let first = tracing::debug_span!(target: "moq_noq::connection", "drive", id = 11);
        let second = tracing::debug_span!(target: "moq_noq::connection", "drive", id = 22);
        let packet = tracing::trace_span!(target: "moq_noq_proto::connection", parent: &first, "recv", pn = 3, path_id = tracing::field::Empty);
        packet.record("path_id", 7);
        second.in_scope(|| {
            // Explicit parent must win over the currently entered sibling.
            tracing::trace!(target: "moq_noq_proto::connection", parent: &packet, "first-handshake");
            tracing::debug!(target: "moq_noq::connection", "second-handshake");
        });
        drop(packet);
        drop(first);
        drop(second);
        tracing::debug!(target: "moq_noq::connection", "outside-connection");
    });
    let snapshot = handle.snapshot();
    let first = snapshot
        .entries()
        .iter()
        .find(|e| e.event().contains("first-handshake"))
        .unwrap();
    assert!(first.event().contains("drive{id=11}"), "{}", first.event());
    assert!(first.event().contains("recv{path_id=7 pn=3}"));
    assert!(!first.event().contains("id=22"));
    let second = snapshot
        .entries()
        .iter()
        .find(|e| e.event().contains("second-handshake"))
        .unwrap();
    assert!(second.event().contains("drive{id=22}"));
    assert!(!second.event().contains("id=11"));
    let outside = snapshot
        .entries()
        .iter()
        .find(|e| e.event().contains("outside-connection"))
        .unwrap();
    assert!(!outside.event().contains("context="));
    let log = exported_log(&handle, &directory.path().join("export.zip"));
    assert!(log.contains("drive{id=11}"));
    assert!(log.contains("recv{path_id=7 pn=3}"));
    drop(worker);
}

#[test]
fn quic_span_context_is_bounded_and_ignores_unrelated_fields() {
    let directory = tempdir().unwrap();
    let (handle, worker, layer) = build(
        Config::new(Paths::for_test(directory.path()), BuildInfo::new("test"))
            .with_stderr(false)
            .with_detailed(true),
    );
    tracing::subscriber::with_default(Registry::default().with(layer), || {
        let long = "界".repeat(10_000);
        let span = tracing::debug_span!(target: "moq_noq::connection", "drive", id = 42, path_id = %long, secret = "do-not-copy", arbitrary = "ignore-me");
        span.in_scope(|| tracing::trace!(target: "moq_noq_proto::connection", "bounded-context"));
    });
    let snapshot = handle.snapshot();
    let event = snapshot.entries()[0].event();
    assert!(event.contains("id=42"));
    assert!(event.contains("[truncated]"));
    assert!(event.len() < 4096);
    assert!(!event.contains("do-not-copy"));
    assert!(!event.contains("ignore-me"));
    drop(worker);
}

#[test]
fn quic_span_context_follows_dispatch_across_threads() {
    let directory = tempdir().unwrap();
    let (handle, worker, layer) = build(
        Config::new(Paths::for_test(directory.path()), BuildInfo::new("test"))
            .with_stderr(false)
            .with_detailed(true),
    );
    let dispatch = tracing::Dispatch::new(Registry::default().with(layer));
    let parent = tracing::dispatcher::with_default(
        &dispatch,
        || tracing::debug_span!(target: "moq_noq::connection", "drive", id = 37),
    );
    let thread_dispatch = dispatch.clone();
    std::thread::spawn(move || {
        tracing::dispatcher::with_default(&thread_dispatch, || {
            tracing::trace!(target: "moq_noq_proto::connection", parent: &parent, "thread-handshake");
        });
    }).join().unwrap();
    let log = exported_log(&handle, &directory.path().join("thread.zip"));
    assert!(log.contains("thread-handshake context=drive{id=37}"));
    drop(worker);
}

#[test]
fn kuic_handshake_is_detailed_only_and_does_not_forward_packet_traces() {
    for strict in [false, true] {
        let directory = tempdir().unwrap();
        let mut config = Config::new(Paths::for_test(directory.path()), BuildInfo::new("test"))
            .with_stderr(false);
        if strict {
            config = config.with_private_location_redaction();
        }
        let (handle, worker, layer) = build(config);
        tracing::subscriber::with_default(Registry::default().with(layer), || {
            let emit = || {
                let span = tracing::debug_span!(target: "moq_tokio::quic::driver::connection", "drive", id = %17, path = "/FAKE_SPAN");
                let _guard = span.enter();
                tracing::debug!(target: "moq_tokio::quic::backend", peer = %"moqt://192.168.1.7:4443", "connecting");
                tracing::debug!(target: "moq_tokio::quic::backend", host = "FAKE_SNI", ip = %"[fd00::1]:443", alpn = "FAKE_ALPN", "accepted");
                tracing::debug!(target: "kuic::endpoint", "handshake failed: {}", "FAKE_CAUSE");
                tracing::debug!(target: "kuic::endpoint", "sending stateless reset for {} to {}", "FAKE_CID", "192.168.1.9:443");
                tracing::trace!(target: "kuic::connection", "handshake confirmed");
                tracing::trace!(target: "kuic::connection", pn = 77, "FAKE_PACKET");
                tracing::trace!(target: "kuic::connection", "established");
                tracing::trace!(target: "kuic::connection", "discarding unexpected pre-handshake packet");
                tracing::trace!(target: "kuic::connection::packet_builder", "FAKE_PACKET");
                tracing::debug!(target: "kuic_sock::udp::imp", "FAKE_SOCKET");
                tracing::info!(target: "moq_tokio::quic::backend", path = "/FAKE_QLOG", "writing qlog");
            };
            emit();
            assert!(handle.snapshot().entries().is_empty());
            handle.set_detailed(true);
            emit();
            handle.set_detailed(false);
            emit();
            assert_eq!(handle.snapshot().entries().len(), 6);
        });
        let log = exported_log(&handle, &directory.path().join("export.zip"));
        for marker in [
            "moqt://192.168.1.7:4443",
            "[fd00::1]:443",
            "handshake failed",
            "sending stateless reset ip=192.168.1.9:443",
            "handshake confirmed context=drive{id=17}",
            "established",
        ] {
            assert!(log.contains(marker), "{marker}");
        }
        assert!(!log.contains("FAKE_"));
        assert!(
            fs::read_to_string(
                handle
                    .file_status()
                    .directory()
                    .unwrap()
                    .join("moqcast.log")
            )
            .unwrap()
            .is_empty()
        );
        drop(worker);
    }
}

#[test]
fn kuic_warnings_and_private_inputs_are_safe_in_ring_files_and_export() {
    for strict in [false, true] {
        for detailed in [false, true] {
            let directory = tempdir().unwrap();
            let mut config = Config::new(Paths::for_test(directory.path()), BuildInfo::new("test"))
                .with_stderr(false)
                .with_detailed(detailed);
            if strict {
                config = config.with_private_location_redaction();
            }
            let (handle, worker, layer) = build(config);
            tracing::subscriber::with_default(Registry::default().with(layer), || {
                let err = "Authorization: Bearer FAKE_TOKEN /Users/FAKE_PATH fingerprint=FAKE_FP";
                tracing::warn!(target: "moq_tokio::client", %err, "QUIC connection failed");
                tracing::warn!(target: "moq_tokio::client", err = "Bearer SecretLetters", "QUIC connection failed");
                tracing::warn!(target: "kuic::connection", "illegal packet: {}", err);
                tracing::warn!(target: "kuic_sock::shard", path = "/FAKE_LOCK", %err, "cannot open the lock file");
                tracing::warn!(target: "moq_tokio::quic::backend", url = "https://FAKE_USER@host/FAKE_PATH", "performing insecure HTTP request for certificate");
                tracing::debug!(target: "moq_tokio::quic::backend", peer = "moqt://FAKE_USER@host/FAKE_PATH?token=FAKE_TOKEN", "connecting");
                tracing::debug!(target: "moq_tokio::accept", %err, listener = 1, "dropped a connection before accepting it");
            });
            let snapshot = handle.snapshot();
            assert!(
                snapshot
                    .entries()
                    .iter()
                    .all(|e| !e.event().contains("FAKE_") && !e.event().contains("SecretLetters"))
            );
            assert_eq!(snapshot.entries().len(), if detailed { 7 } else { 5 });
            let path = directory.path().join("export.zip");
            handle.export(ExportRequest::new(&path)).unwrap();
            let mut archive = zip::ZipArchive::new(fs::File::open(path).unwrap()).unwrap();
            for i in 0..archive.len() {
                let mut contents = String::new();
                archive
                    .by_index(i)
                    .unwrap()
                    .read_to_string(&mut contents)
                    .unwrap();
                assert!(!contents.contains("FAKE_") && !contents.contains("SecretLetters"));
            }
            let logs = handle.file_status().directory().unwrap().to_owned();
            let main = fs::read_to_string(logs.join("moqcast.log")).unwrap();
            assert_eq!(main.lines().count(), 5);
            assert!(!main.contains("FAKE_") && !main.contains("SecretLetters"));
            let detail = fs::read_to_string(logs.join("moqcast-detail.log")).unwrap();
            assert!(!detail.contains("FAKE_"));
            assert_eq!(detail.lines().count(), if detailed { 2 } else { 0 });
            drop(worker);
        }
    }
}

#[test]
fn kuic_warnings_preserve_fault_categories_without_raw_errors() {
    for detailed in [false, true] {
        let directory = tempdir().unwrap();
        let config = Config::new(Paths::for_test(directory.path()), BuildInfo::new("test"))
            .with_stderr(false)
            .with_detailed(detailed);
        let (handle, worker, layer) = build(config);
        tracing::subscriber::with_default(Registry::default().with(layer), || {
            let err = "Bearer SecretLetters /Users/FAKE_PATH";
            tracing::warn!(target: "kuic_sock::bind", wanted = 8388608usize, granted = 212992usize,
                "UDP receive buffer is smaller than requested; raise `net.core.rmem_max` or expect packet loss under load");
            tracing::warn!(target: "kuic_sock::bind", wanted = err, granted = %err,
                "UDP send buffer is smaller than requested; expect packet loss under load");
            tracing::warn!(target: "kuic_sock::bind", %err, "failed to set the UDP receive buffer size");
            tracing::warn!(target: "kuic_sock::bind", %err, "failed to set the UDP send buffer size");
            tracing::error!(target: "moq_tokio::quic::driver::connection", "I/O error: {err}");
            tracing::warn!(target: "moq_tokio::accept", %err, "accept failed; the listener is not serving new connections");
            tracing::warn!(target: "kuic::endpoint", "dropping initial: the server's TLS provider lacks TLS13_AES_128_GCM_SHA256");
            tracing::warn!(target: "kuic::endpoint", "dropping initial: the server's TLS provider lacks TLS13_AES_256_GCM_SHA384");
        });
        let logs = exported_log(&handle, &directory.path().join("warnings.zip"));
        for label in [
            "UDP receive buffer is smaller than requested wanted=8388608 granted=212992",
            "UDP send buffer is smaller than requested",
            "failed to set the UDP receive buffer size",
            "failed to set the UDP send buffer size",
            "I/O error",
            "the listener is not serving new connections",
            "TLS13_AES_128_GCM_SHA256",
            "TLS13_AES_256_GCM_SHA384",
        ] {
            assert!(logs.contains(label), "{label}");
        }
        assert_eq!(logs.matches("wanted=").count(), 1);
        assert!(!logs.contains("SecretLetters") && !logs.contains("FAKE_PATH"));
        drop(worker);
    }
}
