//! What a read of an Installation's logs asks for (`vsd logs`): which lines,
//! from when, matching what. Each value is checked once, here; the backend
//! turns a filter into its native log query and never reads more than it
//! answers (decision D32).
pub use crate::value::{LogCursor, LogPattern};
use crate::value::{Timestamp, ValueError, parse_duration};
use serde::{Deserialize, Serialize};

/// What a log read selects. The backend selects in its log store, so the
/// line bound counts the lines answered, not the lines read.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogFilter {
    pub sources: LogSources,
    /// The oldest line answered.
    pub since: Option<LogTime>,
    /// The newest line answered.
    pub until: Option<LogTime>,
    /// Only lines whose message matches.
    pub grep: Option<LogPattern>,
}

/// Whose lines a read answers; what each means for every backend is the
/// `Logs` port of server.md (B8).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LogSources {
    /// Only the backend's reports that something went wrong with a service
    /// (the second part of `Application`), without the application's output.
    Failures,
    /// The application's output (of one stream, when given), and the
    /// backend's reports that something went wrong with a service (a failed
    /// exit, a kill, an out-of-memory kill, a timeout, an unhealthy health
    /// check), so the reason of a crash is never hidden.
    Application { stream: Option<LogStream> },
    /// Also every start, stop, restart and health change of the services.
    Events { stream: Option<LogStream> },
    /// Every line the backend has for the services, as it has it: for a bug
    /// report.
    Raw,
}
impl Default for LogSources {
    fn default() -> Self {
        Self::Application { stream: None }
    }
}

/// Which output stream of the application a read keeps; the service
/// manager's lines are kept either way. A stream says where a program wrote
/// a line, not how important it is: many programs log everything to stderr.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LogStream {
    Stdout,
    Stderr,
}

/// A bound of a read: a duration before the server's now, or a point in
/// time. Written `30s`, `10m`, `1h30m` or `2026-11-24T18:45:00Z`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LogTime {
    /// Seconds before the time the server reads the log.
    Ago(u64),
    At(Timestamp),
}
impl LogTime {
    pub fn parse(text: &str) -> Result<Self, ValueError> {
        if let Some(ago) = parse_duration(text) {
            return Ok(Self::Ago(ago.as_secs()));
        }
        Timestamp::parse_rfc3339(text).map(Self::At).ok_or(ValueError::new(
            "log time",
            "expected a duration such as 30s, 10m or 1h30m, or a UTC time such as 2026-11-24T18:45:00Z",
        ))
    }
}
impl std::str::FromStr for LogTime {
    type Err = ValueError;
    fn from_str(text: &str) -> Result<Self, ValueError> {
        Self::parse(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_time_is_a_duration_ago_or_a_utc_time() {
        assert_eq!(LogTime::parse("10m").unwrap(), LogTime::Ago(600));
        assert_eq!(LogTime::parse("1h30m").unwrap(), LogTime::Ago(5400));
        assert_eq!(
            LogTime::parse("2026-11-24T18:45:00Z").unwrap(),
            LogTime::At(Timestamp::from_unix_millis(1_795_545_900_000))
        );
        for bad in ["", "10", "yesterday", "2026-11-24 18:45:00", "-5m"] {
            assert!(LogTime::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_time_vsd_prints_reads_back_the_same() {
        for millis in [0, 951_782_400_123, 1_795_545_900_000, 4_102_444_799_999] {
            let time = Timestamp::from_unix_millis(millis);
            assert_eq!(Timestamp::parse_rfc3339(&time.rfc3339()), Some(time));
        }
        for bad in [
            "2026-02-29T00:00:00Z",
            "2026-13-01T00:00:00Z",
            "2026-11-24T24:00:00Z",
        ] {
            assert_eq!(Timestamp::parse_rfc3339(bad), None, "{bad}");
        }
        assert!(Timestamp::parse_rfc3339("2024-02-29T00:00:00Z").is_some());
    }

    #[test]
    fn a_pattern_is_short_and_has_no_control_characters() {
        assert!(LogPattern::new("Traceback|ERROR").is_ok());
        assert!(LogPattern::new("").is_err());
        assert!(LogPattern::new("a\nb").is_err());
        assert!(LogPattern::new("x".repeat(257)).is_err());
    }
}
