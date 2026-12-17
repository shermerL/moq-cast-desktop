mod pro {
    use super::{Config, ConfigError};
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as BASE64};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    const ORIGIN: &str = "https://cdn.moq.pro";

    #[derive(Clone, PartialEq, Eq)]
    pub(super) struct Credential {
        pub token: moq_net::auth::Token,
        pub expiry: SystemTime,
    }

    // These unsigned hints can only select a path and shorten the session.
    // Neither the destination nor any permission comes from the payload.
    #[derive(serde::Deserialize)]
    struct Hints {
        root: Option<String>,
        exp: u64,
    }

    fn path(value: &str) -> Option<&str> {
        let value = value.strip_suffix('/').unwrap_or(value);
        if value.split('/').any(|part| {
            part.is_empty()
                || part.starts_with('.')
                || looks_like_jwt(part)
                || !part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.~".contains(&b))
        }) {
            return None;
        }
        moq_net::Path::new(value).ok()?;
        Some(value)
    }

    pub(super) fn sensitive_paste(value: &str) -> bool {
        let value = value.trim();
        looks_like_jwt(value) || (value.starts_with(ORIGIN) && value.contains('?'))
    }

    fn looks_like_jwt(value: &str) -> bool {
        value
            .split_once('.')
            .and_then(|(head, _)| BASE64.decode(head).ok())
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .is_some_and(|v| v.get("alg").is_some())
    }

    impl Config {
        pub(crate) fn pro(input: &str, scope: &str) -> Result<Self, ConfigError> {
            use ConfigError::Authorization as Invalid;
            let input = input.trim();
            let scope = scope.trim();
            let (jwt, explicit) = if let Some(link) = input.strip_prefix(ORIGIN) {
                let (base, jwt) = link.split_once("?jwt=").ok_or(Invalid)?;
                let base = if base.is_empty() {
                    ""
                } else {
                    base.strip_prefix('/').ok_or(Invalid)?
                };
                if scope.is_empty() == base.is_empty() {
                    return Err(Invalid);
                }
                (jwt, if base.is_empty() { scope } else { base })
            } else {
                (input, scope)
            };
            let token = jwt.parse::<moq_net::auth::Token>().map_err(|_| Invalid)?;
            let mut parts = jwt.split('.');
            let mut decode = || {
                let part = parts.next().filter(|s| !s.is_empty()).ok_or(Invalid)?;
                BASE64.decode(part).map_err(|_| Invalid)
            };
            let header: serde_json::Value =
                serde_json::from_slice(&decode()?).map_err(|_| Invalid)?;
            let hints: Hints = serde_json::from_slice(&decode()?).map_err(|_| Invalid)?;
            decode()?;
            if parts.next().is_some()
                || header["alg"]
                    .as_str()
                    .is_none_or(|a| a.is_empty() || a.eq_ignore_ascii_case("none"))
            {
                return Err(Invalid);
            }
            let root = hints
                .root
                .as_deref()
                .map(|r| path(r).ok_or(Invalid))
                .transpose()?;
            let scope = if explicit.is_empty() {
                root.ok_or(Invalid)?
            } else {
                path(explicit).ok_or(Invalid)?
            };
            if root.is_some_and(|r| {
                scope != r
                    && !scope
                        .strip_prefix(r)
                        .is_some_and(|tail| tail.starts_with('/'))
            }) {
                return Err(Invalid);
            }
            let expiry = UNIX_EPOCH
                .checked_add(Duration::from_secs(hints.exp))
                .ok_or(Invalid)?;
            if expiry <= SystemTime::now() {
                return Err(ConfigError::Expired);
            }
            Ok(Self {
                url: url::Url::parse(&format!("{ORIGIN}/{scope}")).map_err(|_| Invalid)?,
                fingerprint: None,
                credential: Some(Credential { token, expiry }),
            })
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn fixture(payload: &[u8]) -> String {
            format!("eyJhbGciOiJIUzI1NiJ9.{}.YWJj", BASE64.encode(payload))
        }

        #[test]
        fn requires_expiry_and_a_project() {
            let expired = fixture(br#"{"root":"project","exp":1}"#);
            assert_eq!(Config::pro(&expired, ""), Err(ConfigError::Expired));
            assert!(Config::pro(&fixture(br#"{"root":"project"}"#), "").is_err());
            let jwt = fixture(br#"{"exp":4102444800}"#);
            assert!(Config::pro(&jwt, "").is_err());
            assert!(Config::pro(&jwt, "project").is_ok());
            assert!(Config::pro(&jwt, &jwt).is_err());
            assert!(Config::pro(&format!("{ORIGIN}?jwt={jwt}"), "project").is_ok());
            assert!(Config::pro(&format!("{ORIGIN}/?jwt={jwt}"), "project").is_ok());
        }

        #[test]
        fn fixed_origin_and_one_scope_only() {
            let jwt = fixture(br#"{"root":"project","exp":4102444800}"#);
            let config = Config::pro(&jwt, "").unwrap();
            assert_eq!(config.url.as_str(), "https://cdn.moq.pro/project");
            assert!(config.fingerprint.is_none());
            assert!(!format!("{config:?}").contains(&jwt));
            let link = format!("{ORIGIN}/project/room?jwt={jwt}");
            assert!(Config::parse(&link, "").is_err());
            let nested = Config::pro(&link, "").unwrap();
            assert_eq!(nested.url.as_str(), "https://cdn.moq.pro/project/room");
            assert_eq!(nested, Config::pro(&jwt, "project/room").unwrap());
            assert!(Config::pro(&link, "project").is_err());
            for bad in [
                "project2",
                "project/..",
                "project/%2f",
                "project//x",
                "project/?jwt=x",
            ] {
                assert!(Config::pro(&jwt, bad).is_err());
            }
            for bad in [
                link.replace(ORIGIN, "https://cdn.moq.pro.example"),
                link.replace(ORIGIN, "https://user@cdn.moq.pro"),
                format!("{link}&jwt={jwt}"),
                format!("{link}#x"),
            ] {
                assert!(Config::pro(&bad, "").is_err());
            }
        }
    }
}
