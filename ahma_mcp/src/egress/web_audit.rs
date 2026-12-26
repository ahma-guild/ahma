//! Web-egress policy enforcement + audit for ahma's own HTTP tools (R-WEB.9).
//!
//! Pure decision→action mapping and audit-record construction, plus a
//! best-effort JSONL appender. Every outbound request from a governed tool is
//! recorded (allowed, denied, or passed through), so there is a forensic trail
//! of what the agent reached out to.
//!
//! The trail names where a request went, not what it carried (R-WEB.9.1): a
//! record holds the address's scheme, host, port and path. It does not hold
//! the query, the fragment, or a user name and password, which is where signed
//! links and tokens live; see [`audit_url`]. The file is in the project log
//! directory, which by default is inside the workspace, where a sandboxed
//! command can read it.

use ahma_common::web_policy::WebDecision;
use serde::Serialize;

/// What the caller should do with a request after consulting the policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchAction {
    /// Perform the request.
    Proceed,
    /// Refuse the request with this human-readable message.
    Deny(String),
}

/// Map a policy decision to a concrete action. In strict `deny` mode an unknown
/// domain yields [`WebDecision::Prompt`]; until an interactive approval surface
/// is wired (a later PR), that is resolved as a deny with an actionable hint.
pub fn action_for(decision: &WebDecision) -> FetchAction {
    match decision {
        WebDecision::Allow { .. } => FetchAction::Proceed,
        WebDecision::Deny { reason } => FetchAction::Deny(format!("web egress blocked: {reason}")),
        WebDecision::Prompt { domain } => FetchAction::Deny(format!(
            "web egress blocked: '{domain}' is not approved and the web policy is `deny`. \
             A human can allow it with:\n  ahma egress allow {domain}\n\
             (or add it to [web].always_allow in ~/.ahma/settings.toml)."
        )),
    }
}

/// One audited outbound request (R-WEB.9.2 shape).
#[derive(Debug, Clone, Serialize)]
pub struct WebAuditRecord {
    pub ts: String,
    pub kind: &'static str,
    pub tool: String,
    pub method: &'static str,
    /// The address as [`audit_url`] gives it, never as the tool received it.
    pub url: String,
    /// The host, or empty when the address has none ([`domain_of`]).
    pub domain: String,
    pub decision: &'static str,
    pub matched_pattern: Option<String>,
}

/// What a record keeps of the address a tool asked for (R-WEB.9.1): the form
/// the link broker's audit keeps (`links::policy::audit_form_of`), which is
/// scheme, host, port and path, the lengths of the query and the fragment, and
/// `credentials removed` when it had a user name or password. Then the
/// redaction and the length limit of the execution audit log, as for a link.
///
/// An address ahma would not fetch (not `http` or `https`, or one that does
/// not parse) is recorded as its length only. Its text is whatever the caller
/// sent, a `data:` address is all payload, and the request is refused anyway.
pub fn audit_url(raw: &str) -> String {
    use crate::adapter::audit::{MAX_ARGS_SUMMARY_CHARS, redact_and_bound};
    let form = match url::Url::parse(raw) {
        Ok(parsed) if matches!(parsed.scheme(), "http" | "https") && parsed.has_host() => {
            crate::links::policy::audit_form_of(&parsed)
        }
        _ => format!("(not an http or https address, {} bytes)", raw.len()),
    };
    redact_and_bound(&form, MAX_ARGS_SUMMARY_CHARS)
}

/// The host a record names for `url`: empty when the address has no host ahma
/// would fetch from. Never the address itself, which is what a record held
/// as its `domain` for an address that did not parse.
pub fn domain_of(url: &str) -> String {
    ahma_common::web_policy::url_coordinates(url).map_or_else(String::new, |(_, host, _)| host)
}

/// Build an audit record from a decision. `ts` is supplied by the caller (stamp
/// with [`ahma_common::timestamp::rfc3339_local_now`]), keeping this pure.
/// `url` is the address as the tool received it; the record keeps
/// [`audit_url`] of it.
pub fn record(
    tool: &str,
    url: &str,
    domain: &str,
    decision: &WebDecision,
    ts: String,
) -> WebAuditRecord {
    let matched_pattern = match decision {
        WebDecision::Allow { matched } => Some(matched.clone()),
        _ => None,
    };
    WebAuditRecord {
        ts,
        kind: "web_request",
        tool: tool.to_string(),
        method: "GET",
        url: audit_url(url),
        domain: domain.to_string(),
        decision: decision.label(),
        matched_pattern,
    }
}

/// File name of the web request log inside the project log directory.
pub(crate) const WEB_EGRESS_LOG_FILE_NAME: &str = "web_egress.jsonl";

/// Append `record` as one JSON line to `<log_dir>/web_egress.jsonl`. Best-effort
/// (R-WEB.9.3): any error is logged at debug and swallowed so it never blocks or
/// fails the request. Only the user may read the file (SPEC R-LOG.13).
///
/// Nothing rotates or deletes this file: the startup sweep of the log
/// directory does not match its name, and it has no size limit.
pub async fn append(record: &WebAuditRecord) {
    let path = crate::utils::logging::project_log_dir().join(WEB_EGRESS_LOG_FILE_NAME);
    let write = async {
        if let Some(parent) = path.parent() {
            crate::utils::logging::prepare_log_dir_async(parent).await?;
        }
        ahma_common::jsonl::append(&path, record).await
    };
    if let Err(e) = write.await {
        tracing::debug!("web audit append failed ({}): {e}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allow_proceeds_deny_and_prompt_refuse() {
        assert_eq!(
            action_for(&WebDecision::Allow {
                matched: "api.github.com".into()
            }),
            FetchAction::Proceed
        );
        assert!(matches!(
            action_for(&WebDecision::Deny {
                reason: "never_allow".into()
            }),
            FetchAction::Deny(_)
        ));
        match action_for(&WebDecision::Prompt {
            domain: "unknown.example".into(),
        }) {
            FetchAction::Deny(msg) => {
                assert!(msg.contains("ahma egress allow unknown.example"), "{msg}");
            }
            other => panic!("expected Deny, got {other:?}"),
        }
    }

    /// SPEC R-LOG.13: where requests went is readable only by the user, new and
    /// left readable by others by an earlier version.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_log_is_readable_only_by_the_user() {
        use std::os::unix::fs::PermissionsExt as _;
        let tmp = tempfile::tempdir().unwrap();
        // SAFETY: nextest runs each test in its own process.
        unsafe { std::env::set_var("AHMA_TEST_LOG_DIR", tmp.path()) };
        let path = tmp.path().join(WEB_EGRESS_LOG_FILE_NAME);
        let r = record(
            "fetch_webpage",
            "https://api.github.com/x",
            "api.github.com",
            &WebDecision::Allow {
                matched: "*.github.com".into(),
            },
            "2026-07-02T00:00:00Z".into(),
        );
        for _ in 0..2 {
            append(&r).await;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        unsafe { std::env::remove_var("AHMA_TEST_LOG_DIR") };
    }

    #[test]
    fn record_captures_decision_and_matched_pattern() {
        let r = record(
            "fetch_webpage",
            "https://api.github.com/x",
            "api.github.com",
            &WebDecision::Allow {
                matched: "*.github.com".into(),
            },
            "2026-07-02T00:00:00Z".into(),
        );
        assert_eq!(r.decision, "allow");
        assert_eq!(r.matched_pattern.as_deref(), Some("*.github.com"));
        assert_eq!(r.method, "GET");
        assert_eq!(r.kind, "web_request");
        let json = serde_json::to_string(&r).unwrap();
        assert!(json.contains("\"domain\":\"api.github.com\""));

        let denied = record(
            "fetch_webpage",
            "https://x.example/",
            "x.example",
            &WebDecision::Deny {
                reason: "blocked".into(),
            },
            "2026-07-02T00:00:00Z".into(),
        );
        assert_eq!(denied.decision, "deny");
        assert!(denied.matched_pattern.is_none());
    }

    /// A record held the whole address of every request: the query of a
    /// signed link, a fragment, a user name and password. It keeps where the
    /// request went and how much was left out. The values are fixtures.
    #[test]
    fn a_record_keeps_no_query_fragment_or_credentials() {
        let secrets = [
            "CANARYuser01234",
            "CANARYpass56789",
            "CANARYquery0123",
            "CANARYfrag45678",
        ];
        let raw = format!(
            "https://{}:{}@files.example.com/report/q4.pdf?X-Signature={}#{}",
            secrets[0], secrets[1], secrets[2], secrets[3]
        );
        let r = record(
            "fetch_webpage",
            &raw,
            "files.example.com",
            &WebDecision::Allow {
                matched: "*.example.com".into(),
            },
            "2026-07-02T00:00:00Z".into(),
        );
        let json = serde_json::to_string(&r).unwrap();
        for (i, secret) in secrets.iter().enumerate() {
            assert!(!json.contains(secret), "value {i} reached the record");
        }
        assert_eq!(
            r.url,
            "https://files.example.com/report/q4.pdf (query 27 bytes, fragment 15 bytes, \
             credentials removed)"
        );
        assert_eq!(r.domain, "files.example.com");
    }

    /// An address ahma will not fetch was recorded as typed. Only its length
    /// is kept: a `data:` address is all payload, and one that does not parse
    /// is whatever the caller sent. The value is a fixture.
    #[test]
    fn an_address_that_is_not_fetched_is_recorded_as_its_length() {
        let secret = "CANARYvalue0123456789";
        for raw in [
            format!("data:text/plain,{secret}"),
            format!("ftp://files.example.com/x?token={secret}"),
            format!("files.example.com/x?token={secret}"),
        ] {
            let r = record(
                "fetch_webpage",
                &raw,
                "",
                &WebDecision::Deny {
                    reason: "unsupported or malformed URL".into(),
                },
                "2026-07-02T00:00:00Z".into(),
            );
            let json = serde_json::to_string(&r).unwrap();
            assert!(
                !json.contains(secret),
                "the value reached the record of an address {} bytes long",
                raw.len()
            );
            assert_eq!(
                r.url,
                format!("(not an http or https address, {} bytes)", raw.len())
            );
        }
    }

    /// An address with nothing to leave out is recorded as the parser writes
    /// it, so the trail still says where each request went.
    #[test]
    fn a_plain_address_is_recorded_whole() {
        assert_eq!(
            audit_url("https://api.github.com/repos/o/r"),
            "https://api.github.com/repos/o/r"
        );
    }

    /// The `domain` of an address with no host to fetch from was the address
    /// itself, a second copy of whatever it held. It is empty. The value is a
    /// fixture.
    #[test]
    fn the_domain_of_an_address_is_its_host_or_nothing() {
        assert_eq!(
            domain_of("https://api.github.com/repos/o/r?page=2"),
            "api.github.com"
        );
        let secret = "CANARYvalue0123456789";
        for raw in [
            format!("ftp://files.example.com/x?token={secret}"),
            format!("files.example.com/x?token={secret}"),
        ] {
            assert_eq!(domain_of(&raw), "", "an address {} bytes long", raw.len());
        }
    }
}
