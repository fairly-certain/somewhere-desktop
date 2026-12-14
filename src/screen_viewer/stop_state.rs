//! Typed exact-session Stop cleanup classification and sequence-fenced state.
//!
//! Keeps raw daemon error text and session identifiers out of shareable attempt summaries while
//! allowing Stop retries and late RPC replies to update the exact attempt safely.

use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StopFailureKind {
    DaemonOffline,
    Timeout,
    Forbidden,
    NotFound,
    Transport,
    Other,
}

impl StopFailureKind {
    #[must_use]
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::DaemonOffline => "daemon_offline",
            Self::Timeout => "timeout",
            Self::Forbidden => "forbidden",
            Self::NotFound => "not_found",
            Self::Transport => "transport",
            Self::Other => "other",
        }
    }

    #[must_use]
    pub(crate) fn from_core_error(err: &sw_client_core::CoreError) -> Self {
        use sw_client_core::CoreError;
        match err {
            CoreError::Unreachable { detail, .. } => {
                let lower = detail.to_ascii_lowercase();
                if lower.contains("timed out") || lower.contains("timeout") {
                    Self::Timeout
                } else {
                    Self::DaemonOffline
                }
            }
            CoreError::Refused { status, .. } => match *status {
                401 | 403 => Self::Forbidden,
                404 => Self::NotFound,
                408 | 504 => Self::Timeout,
                502 | 503 => Self::Transport,
                _ => Self::Other,
            },
            _ => Self::Other,
        }
    }

    #[must_use]
    pub(crate) fn from_error_message(message: &str) -> Self {
        let lower = message.to_ascii_lowercase();
        if lower.contains("offline") || lower.contains("not running") {
            Self::DaemonOffline
        } else if lower.contains("timed out")
            || lower.contains("timeout")
            || lower.contains("did not complete within")
            || lower.contains("after its deadline")
        {
            Self::Timeout
        } else if lower.contains("forbidden")
            || lower.contains("permission")
            || lower.contains("denied")
            || lower.contains("unauthori")
        {
            Self::Forbidden
        } else if lower.contains("not found") || lower.contains("no active") {
            Self::NotFound
        } else if lower.contains("connection")
            || lower.contains("broken pipe")
            || lower.contains("reset")
            || lower.contains("unreachable")
            || lower.contains("socket")
            || lower.contains("busy or unavailable")
        {
            Self::Transport
        } else {
            Self::Other
        }
    }
}

/// Typed cleanup confirmation for one exact screen attempt.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum StopConfirmation {
    #[default]
    Unknown,
    Confirmed,
    NoMatchingSession,
    Failed(StopFailureKind),
}

impl StopConfirmation {
    #[must_use]
    pub(crate) fn from_stop_response(body: &str) -> Self {
        let message = serde_json::from_str::<Value>(body)
            .ok()
            .and_then(|v| v.get("message").and_then(Value::as_str).map(str::to_owned));
        match message.as_deref() {
            Some("Screen sharing stopped cleanly") => Self::Confirmed,
            Some(msg) if msg.starts_with("No matching active") || msg.starts_with("No active") => {
                Self::NoMatchingSession
            }
            _ => Self::Unknown,
        }
    }

    #[must_use]
    pub(crate) fn from_core_result(res: &Result<String, sw_client_core::CoreError>) -> Self {
        match res {
            Ok(body) => Self::from_stop_response(body),
            Err(err) => Self::Failed(StopFailureKind::from_core_error(err)),
        }
    }

    #[must_use]
    pub(crate) const fn is_acknowledged(self) -> Option<bool> {
        match self {
            Self::Confirmed => Some(true),
            Self::Failed(_) => Some(false),
            Self::NoMatchingSession | Self::Unknown => None,
        }
    }

    #[must_use]
    pub(crate) const fn failure_kind(self) -> Option<StopFailureKind> {
        match self {
            Self::Failed(kind) => Some(kind),
            _ => None,
        }
    }
}

/// Latest cleanup confirmation recorded for this attempt (updatable on Stop retry).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct CleanupState {
    pub(crate) stop: StopConfirmation,
    pub(crate) attempts: u32,
    latest_seq: u32,
    latest_is_final: bool,
}

impl CleanupState {
    pub(crate) fn begin_attempt(&mut self) -> u32 {
        self.attempts = self.attempts.saturating_add(1);
        self.attempts
    }

    pub(crate) fn record_for(&mut self, seq: u32, confirmation: StopConfirmation, is_final: bool) {
        if seq < self.latest_seq {
            return;
        }
        if seq == self.latest_seq && self.latest_is_final && !is_final {
            return;
        }
        self.latest_seq = seq;
        self.latest_is_final = is_final;
        self.stop = confirmation;
    }
}
