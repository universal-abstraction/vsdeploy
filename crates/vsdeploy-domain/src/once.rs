//! A command run once in a new container of a service (`vsd run`): its time
//! limit, how it ended, and how the operation log marks what it printed.
use crate::{
    logs::LogStream,
    value::{LogicalName, ValueError, parse_duration},
};
use serde::{Deserialize, Serialize};

/// How long a command may run: the Installation is busy meanwhile, so none
/// runs without a limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u32", into = "u32")]
pub struct TimeLimit(u32);
impl TimeLimit {
    const MAX_SECONDS: u32 = 7 * 24 * 3600;

    pub fn from_seconds(seconds: u32) -> Result<Self, ValueError> {
        if (1..=Self::MAX_SECONDS).contains(&seconds) {
            Ok(Self(seconds))
        } else {
            Err(Self::invalid())
        }
    }
    pub fn as_duration(self) -> std::time::Duration {
        std::time::Duration::from_secs(self.0.into())
    }
    fn invalid() -> ValueError {
        ValueError::new(
            "time limit",
            "expected a duration such as 30s, 10m or 1h30m, from 1s to 168h",
        )
    }
}
impl TryFrom<u32> for TimeLimit {
    type Error = ValueError;
    fn try_from(seconds: u32) -> Result<Self, ValueError> {
        Self::from_seconds(seconds)
    }
}
impl From<TimeLimit> for u32 {
    fn from(limit: TimeLimit) -> Self {
        limit.0
    }
}
impl std::str::FromStr for TimeLimit {
    type Err = ValueError;
    fn from_str(text: &str) -> Result<Self, ValueError> {
        let seconds = parse_duration(text).and_then(|limit| u32::try_from(limit.as_secs()).ok());
        Self::from_seconds(seconds.ok_or_else(Self::invalid)?)
    }
}

/// How a command that ran once ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum OnceEnd {
    /// With this exit code; 128 and the signal's number after a signal.
    Exited(u8),
    /// It was ended at its time limit.
    TimedOut,
}
impl OnceEnd {
    pub fn succeeded(self) -> bool {
        self == Self::Exited(0)
    }
}
/// "exited with 2", "was ended at its time limit".
impl std::fmt::Display for OnceEnd {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            // 128 + SIGKILL: nobody but the kernel or a person sends it.
            Self::Exited(137) => f.write_str("exited with 137 (killed; a memory limit?)"),
            Self::Exited(code) => write!(f, "exited with {code}"),
            Self::TimedOut => f.write_str("was ended at its time limit"),
        }
    }
}

/// What a succeeded run records: the command ran to an end, good or bad.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ran {
    pub service: LogicalName,
    pub end: OnceEnd,
}

/// A piece of what the command printed, as the operation log keeps it: a
/// line of the log is `TIME MARK TEXT`, and the mark tells the command's
/// output from everything else in the log, one stream from the other, and a
/// whole line from a piece without its newline (a long line, or the end of
/// an output that has none).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Printed<T> {
    pub stream: LogStream,
    pub whole: bool,
    pub text: T,
}
impl<T: AsRef<str>> Printed<T> {
    pub fn logged(&self) -> String {
        let stream = match self.stream {
            LogStream::Stdout => '1',
            LogStream::Stderr => '2',
        };
        let end = if self.whole { '|' } else { '+' };
        format!("{stream}{end} {}", self.text.as_ref())
    }
}
impl<'a> Printed<&'a str> {
    /// What a line of the log without its time says the command printed.
    pub fn of(logged: &'a str) -> Option<Self> {
        let (mark, text) = logged.split_at_checked(3)?;
        let (stream, whole) = match mark {
            "1| " => (LogStream::Stdout, true),
            "1+ " => (LogStream::Stdout, false),
            "2| " => (LogStream::Stderr, true),
            "2+ " => (LogStream::Stderr, false),
            _ => return None,
        };
        Some(Self {
            stream,
            whole,
            text,
        })
    }
}

/// How the line begins, after its time, that ends a full operation log.
pub const LOG_FULL: &str = "log truncated at ";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_limit_is_a_duration_of_at_most_a_week() {
        let limit: TimeLimit = "1h30m".parse().unwrap();
        assert_eq!(limit.as_duration().as_secs(), 5400);
        assert!("168h".parse::<TimeLimit>().is_ok());
        for bad in ["", "0s", "10", "169h", "-1s", "99999999h"] {
            assert!(bad.parse::<TimeLimit>().is_err(), "{bad}");
        }
        assert!(serde_json::from_str::<TimeLimit>("0").is_err());
    }

    #[test]
    fn a_logged_piece_reads_back_the_same_and_nothing_else_reads_as_one() {
        for stream in [LogStream::Stdout, LogStream::Stderr] {
            for whole in [true, false] {
                for text in ["", "a b", "1| x", "ж"] {
                    let printed = Printed {
                        stream,
                        whole,
                        text,
                    };
                    let logged = printed.logged();
                    assert_eq!(Printed::of(&logged), Some(printed));
                }
            }
        }
        for other in ["| x", "$ some command", "exit 1 after 0.1 s", "", "ж|"] {
            assert_eq!(Printed::of(other), None, "{other}");
        }
    }
}
