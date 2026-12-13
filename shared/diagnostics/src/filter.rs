use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tracing::Level;

const DETAILED_TARGETS: &[&str] = &[
    "moq_cast_desktop",
    "moqcast_macos",
    "moqcast_windows",
    "moqcast_diagnostics",
    "moq_audio",
    "moq_video",
    "moq_mux",
    "hang",
];
const WARN_CAPPED_TARGETS: &[&str] = &["moq_tokio", "mdns_sd"];

#[derive(Clone)]
pub(crate) struct FilterPolicy {
    detailed: Arc<AtomicBool>,
    private_targets_only: bool,
}

impl FilterPolicy {
    pub(crate) fn new(detailed: bool, private_targets_only: bool) -> Self {
        Self {
            detailed: Arc::new(AtomicBool::new(detailed)),
            private_targets_only,
        }
    }

    pub(crate) fn detailed(&self) -> bool {
        self.detailed.load(Ordering::Relaxed)
    }

    pub(crate) fn set_detailed(&self, detailed: bool) {
        if self.detailed.swap(detailed, Ordering::Relaxed) != detailed {
            tracing::callsite::rebuild_interest_cache();
        }
    }

    pub(crate) fn allows(&self, level: &Level, target: &str) -> bool {
        if crate::kuic::handles(target) {
            return *level <= Level::WARN
                || self.detailed()
                    && match *level {
                        Level::DEBUG => matches!(
                            target,
                            "kuic::connection"
                                | "kuic::endpoint"
                                | "moq_tokio::quic::backend"
                                | "moq_tokio::accept"
                                | crate::kuic::DRIVER
                        ),
                        Level::TRACE => target == "kuic::connection",
                        _ => false,
                    };
        }
        if self.detailed() && quic_detail_target(target) {
            return true;
        }
        if self.private_targets_only
            && !matches_target(target, DETAILED_TARGETS)
            && !matches_target(target, WARN_CAPPED_TARGETS)
        {
            return false;
        }
        if self.detailed() && mdns_detail_target(target) {
            return true;
        }
        if self.detailed()
            && severity(level) <= severity(&Level::DEBUG)
            && transport_detail_target(target)
        {
            return true;
        }
        if matches_target(target, WARN_CAPPED_TARGETS) {
            return severity(level) <= severity(&Level::WARN);
        }
        if severity(level) <= severity(&Level::INFO) {
            return true;
        }
        self.detailed()
            && severity(level) <= severity(&Level::DEBUG)
            && matches_target(target, DETAILED_TARGETS)
    }

    pub(crate) fn description(&self) -> String {
        format!(
            "base=info; detailed={}; moq_tokio=warn; transport_details=debug_when_detailed; quic_details=trace_when_detailed; kuic=warn_and_selected_handshakes_when_detailed; mdns_sd=warn; mdns_receive_parse_cache=trace_when_detailed",
            if self.detailed() { "on" } else { "off" }
        )
    }
}

pub(crate) fn mdns_detail_target(target: &str) -> bool {
    matches!(
        target,
        "mdns_sd::service_daemon" | "mdns_sd::dns_parser" | "mdns_sd::dns_cache"
    )
}

pub(crate) fn transport_detail_target(target: &str) -> bool {
    matches!(
        target,
        "moq_tokio::server"
            | "moq_tokio::noq"
            | "moq_tokio::connection"
            | "moq_tokio::client"
            | "moq_tokio::mdns"
    )
}

pub(crate) fn quic_detail_target(target: &str) -> bool {
    matches!(
        target,
        "moq_noq::endpoint"
            | "moq_noq::connection"
            | "moq_noq_proto::endpoint"
            | "moq_noq_udp"
            | "moq_noq_udp::imp"
    ) || matches_target(target, &["moq_noq_proto::connection"])
}

fn matches_target(target: &str, allowed: &[&str]) -> bool {
    allowed.iter().any(|prefix| {
        target == *prefix
            || target
                .strip_prefix(prefix)
                .is_some_and(|suffix| suffix.starts_with("::"))
    })
}

fn severity(level: &Level) -> u8 {
    match *level {
        Level::ERROR => 0,
        Level::WARN => 1,
        Level::INFO => 2,
        Level::DEBUG => 3,
        Level::TRACE => 4,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detailed_toggle_only_raises_allowed_targets() {
        let policy = FilterPolicy::new(false, false);
        assert!(policy.allows(&Level::INFO, "moq_cast_desktop::runtime"));
        assert!(!policy.allows(&Level::DEBUG, "moq_cast_desktop::runtime"));
        assert!(!policy.allows(&Level::DEBUG, "unrelated_dependency"));

        policy.set_detailed(true);
        assert!(policy.allows(&Level::DEBUG, "moq_cast_desktop::runtime"));
        assert!(!policy.allows(&Level::DEBUG, "unrelated_dependency"));
    }

    #[test]
    fn windows_application_debug_requires_detailed_mode() {
        let policy = FilterPolicy::new(false, false);
        assert!(!policy.allows(&Level::DEBUG, "moqcast_windows::playback"));

        policy.set_detailed(true);
        assert!(policy.allows(&Level::DEBUG, "moqcast_windows::playback"));
    }

    #[test]
    fn macos_application_debug_requires_detailed_mode() {
        let policy = FilterPolicy::new(false, false);
        assert!(!policy.allows(&Level::DEBUG, "moqcast_macos::playback"));

        policy.set_detailed(true);
        assert!(policy.allows(&Level::DEBUG, "moqcast_macos::playback"));
    }

    #[test]
    fn transport_detail_targets_require_detailed_mode() {
        let policy = FilterPolicy::new(false, true);
        for target in ["moq_tokio::server", "moq_tokio::noq"] {
            assert!(!policy.allows(&Level::DEBUG, target));
        }
        policy.set_detailed(true);
        for target in ["moq_tokio::server", "moq_tokio::noq"] {
            assert!(policy.allows(&Level::DEBUG, target));
            assert!(!policy.allows(&Level::TRACE, target));
        }
        assert!(policy.allows(&Level::DEBUG, "moq_tokio::connection"));
        assert!(!policy.allows(&Level::DEBUG, "mdns_sd"));
        policy.set_detailed(false);
        assert!(!policy.allows(&Level::DEBUG, "moq_tokio::server"));
    }

    #[test]
    fn sensitive_targets_remain_warn_capped() {
        let policy = FilterPolicy::new(true, false);
        for target in ["moq_tokio", "moq_tokio::connect", "mdns_sd::service"] {
            assert!(policy.allows(&Level::WARN, target));
            assert!(!policy.allows(&Level::INFO, target));
            assert!(!policy.allows(&Level::DEBUG, target));
        }
    }

    #[test]
    fn private_target_policy_excludes_unknown_dependencies() {
        let policy = FilterPolicy::new(true, true);
        assert!(policy.allows(&Level::INFO, "moqcast_macos::runtime"));
        assert!(policy.allows(&Level::DEBUG, "moq_video::decode"));
        assert!(policy.allows(&Level::WARN, "moq_tokio::connect"));
        assert!(!policy.allows(&Level::ERROR, "unknown_dependency"));
    }
}
