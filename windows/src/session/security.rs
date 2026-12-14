//! Strict LAN peer request-path construction and authorization.

const CLUSTER_PATH: &str = "/.cluster";

pub(crate) fn peer_path(credential: &str) -> String {
    format!("{CLUSTER_PATH}/{credential}")
}

pub(crate) fn authorized(path: &str, expected: &str) -> bool {
    let Some(presented) = path
        .strip_prefix(CLUSTER_PATH)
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
    fn accepts_only_the_exact_cluster_path_and_credential() {
        assert_eq!(peer_path("expected"), "/.cluster/expected");
        assert!(authorized("/.cluster/expected", "expected"));
        assert!(!authorized("/.cluster/wrong", "expected"));
        assert!(!authorized("/.cluster", "expected"));
        assert!(!authorized("/.cluster/", "expected"));
        assert!(!authorized("/.cluster/expected/extra", "expected"));
        assert!(!authorized("/.clusterish/expected", "expected"));
    }
}
