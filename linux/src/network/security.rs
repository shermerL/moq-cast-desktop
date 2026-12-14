//! Peer request-path construction and constant-time credential checks.

const PEER_PATH: &str = "/.cluster";

pub(crate) fn peer_path(credential: &str) -> String {
    format!("{PEER_PATH}/{credential}")
}

pub(crate) fn authorized(path: &str, expected: &str) -> bool {
    let Some(presented) = path
        .strip_prefix(PEER_PATH)
        .and_then(|path| path.strip_prefix('/'))
    else {
        return false;
    };
    !presented.is_empty()
        && !presented.contains('/')
        && rind::constant_time::verify(expected.as_bytes(), presented.as_bytes()).is_ok()
}

#[cfg(test)]
mod tests {
    use super::{authorized, peer_path};

    #[test]
    fn rejects_changed_truncated_or_extended_credentials() {
        for expected in ["a".repeat(32), "b".repeat(64)] {
            let path = format!("/.cluster/{expected}");
            assert!(authorized(&path, &expected));
            for index in 0..expected.len() {
                let mut changed = expected.as_bytes().to_vec();
                changed[index] = b'c';
                let presented = String::from_utf8(changed).unwrap();
                assert!(!authorized(&format!("/.cluster/{presented}"), &expected));
            }
            for presented in [
                String::new(),
                expected[..expected.len() - 1].to_owned(),
                format!("{expected}c"),
                format!("{expected}/extra"),
            ] {
                assert!(!authorized(&format!("/.cluster/{presented}"), &expected));
            }
            assert!(!authorized(&format!("/.clusterish/{expected}"), &expected));
        }
        assert!(!authorized("/.cluster/", ""));
    }

    #[test]
    fn accepts_only_the_exact_peer_path_and_credential() {
        assert_eq!(peer_path("abc123"), "/.cluster/abc123");
        assert!(authorized("/.cluster/abc123", "abc123"));
        assert!(!authorized("/.cluster/wrong", "abc123"));
        assert!(!authorized("/.cluster", "abc123"));
        assert!(!authorized("/.clusterish/abc123", "abc123"));
    }
}
