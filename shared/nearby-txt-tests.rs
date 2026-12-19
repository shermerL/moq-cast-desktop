//! Contract tests for the Desktop mDNS extension. No daemon or network is needed.

use mdns_sd::{ServiceInfo, TxtProperties};
use moq_tokio::mdns::{ApplicationTxt, Config, TxtError};
use moq_tokio::secret::Secret;

// Cargo does not run a dependency's unit tests with the application. Exercise the
// private registration and selection code without exposing it on the SDK API.
mod wire {
    include!("vendor/moq-tokio/src/mdns/txt.rs");
}

#[test]
fn local_listener_survives_conflict_renames_without_hiding_same_named_peers() {
    let is_local = |name: &str, port, nonce: &str, fingerprint: &str| {
        let service = ServiceInfo::new(
            "_moq._udp.local.",
            name,
            "example.local.",
            "192.0.2.1",
            port,
            &[("n", nonce), ("fp", fingerprint)][..],
        )
        .unwrap()
        .as_resolved_service();
        wire::is_local_listener(&service, 4443, Some("local-cert"), "local-nonce")
    };

    for name in ["example (2)", "example (3)", "example (312)"] {
        assert!(is_local(name, 4443, "local-nonce", "local-cert"));
        assert!(!is_local(name, 4443, "peer-nonce", "peer-cert"));
        assert!(!is_local(name, 4443, "peer-nonce", "local-cert"));
        assert!(!is_local(name, 4443, "local-nonce", "peer-cert"));
        assert!(!is_local(name, 4444, "local-nonce", "local-cert"));
    }
}

#[test]
fn rejects_invalid_reserved_and_duplicate_keys_before_registration() {
    let mut txt = ApplicationTxt::default();
    for key in ["", "x=y", "é", "x\0", "x\x1f", "x\x7f", &"x".repeat(256)] {
        assert!(matches!(
            txt.insert(key, Some(&[])),
            Err(TxtError::InvalidKey)
        ));
    }
    for key in ["fp", "fP", "NODE", "nOdE", "N", "A"] {
        assert!(matches!(txt.insert(key, None), Err(TxtError::Reserved)));
        assert!(matches!(
            txt.insert(key, Some(b"x")),
            Err(TxtError::Reserved)
        ));
    }
    txt.insert("X-demo", None).unwrap();
    assert!(matches!(
        txt.insert("x-DEMO", Some(b"duplicate")),
        Err(TxtError::Duplicate)
    ));
    txt.insert("other", Some(b"")).unwrap();
    assert!(matches!(
        txt.insert("OTHER", None),
        Err(TxtError::Duplicate)
    ));
}

#[test]
fn limits_wire_bytes_and_requests_independently() {
    let mut txt = ApplicationTxt::default();
    assert!(matches!(
        txt.insert("x", Some(&[0; 254])),
        Err(TxtError::TooLarge)
    ));
    txt.insert("x", Some(&[0; 253])).unwrap();
    assert!(matches!(
        txt.insert("y", Some(&[])),
        Err(TxtError::TooLarge)
    ));
    for key in ["x1", "x2", "x3", "x4", "x5", "x6", "x7"] {
        txt.insert(key, None).unwrap();
    }
    assert!(matches!(txt.insert("x8", None), Err(TxtError::TooLarge)));
}

#[test]
fn only_outgoing_fields_are_appended_to_the_original_record() {
    let mut txt = wire::ApplicationTxt::default();
    txt.insert("x-demo", Some(b"\0=\xff")).unwrap();
    txt.insert("read", None).unwrap();
    assert!(txt.insert("FP", Some(b"conflict")).is_err());
    assert!(txt.insert("X-DEMO", Some(b"duplicate")).is_err());
    txt.insert("empty", Some(b"")).unwrap();
    let mut properties = vec![("fp", "original").into(), ("n", "marker").into()];
    let keys = txt.register(&mut properties);
    assert_eq!(keys, ["x-demo", "read", "empty"]);
    let info = ServiceInfo::new(
        "_test._sub._moq._udp.local.",
        "test",
        "test.local.",
        "192.0.2.1",
        4443,
        properties,
    )
    .unwrap();
    let fields: Vec<_> = info
        .get_properties()
        .iter()
        .map(|p| (p.key(), p.val()))
        .collect();
    assert_eq!(
        fields,
        [
            ("fp", Some(&b"original"[..])),
            ("n", Some(&b"marker"[..])),
            ("x-demo", Some(&b"\0=\xff"[..])),
            ("empty", Some(&b""[..])),
        ]
    );
}

#[test]
fn first_wire_occurrence_wins_even_when_bare_empty_or_non_utf8() {
    let bytes = b"\x04flag\x06Flag=1\x06EMPTY=\x07empty=2\x06X=\xff\0=a\x03x=3\x05n=abc\x03y=4";
    let properties = TxtProperties::from(&bytes[..]);
    let mut txt = wire::ApplicationTxt::default();
    for key in ["x", "flag", "empty", "missing"] {
        txt.insert(key, None).unwrap();
    }
    let keys = txt.register(&mut Vec::new());
    let received = wire::TxtSnapshot::read(&keys, &properties);
    assert_eq!(received.get("FLAG"), Some(None));
    assert_eq!(received.get("empty"), Some(Some(&[][..])));
    assert_eq!(received.get("x"), Some(Some(&b"\xff\0=a"[..])));
    assert_eq!(received.get("missing"), None);
    assert_eq!(received.get("n"), None);
    assert_eq!(received.get("y"), None);
}

#[tokio::test]
async fn application_fields_cannot_bind_a_secret() {
    let mut txt = ApplicationTxt::default();
    txt.insert("example", Some(b"public")).unwrap();
    let config = Config::new("example".parse().unwrap(), 4443).with_secret(Secret::from([7; 32]));
    let original = config
        .clone()
        .advertise()
        .await
        .err()
        .expect("unbound secret");
    let extended = config
        .advertise_with_txt(txt)
        .await
        .err()
        .expect("unbound secret");
    assert!(
        original
            .to_string()
            .contains("a secret needs a fingerprint or a node URL")
    );
    assert_eq!(extended.to_string(), original.to_string());
}
