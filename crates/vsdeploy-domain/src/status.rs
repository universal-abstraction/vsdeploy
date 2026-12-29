//! Observed runtime state: read from the backend when asked, never stored
//! (docs/domain.md, Installation).

/// How an observed service runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum RunState {
    Running,
    Starting,
    Stopping,
    Stopped,
    Failed,
    /// No instance of the service exists.
    Absent,
    /// A state the backend does not know.
    #[default]
    Unknown,
}

/// The result of a service's health check, when it has one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Health {
    Healthy,
    Unhealthy,
    /// The check has not passed yet within its start period.
    Starting,
}

/// The newest run of a service's health check (D26).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct HealthCheck {
    pub at: crate::Timestamp,
    pub exit_code: i32,
    /// The last line of what the check printed, at most
    /// [`HealthCheck::OUTPUT_MAX`] characters: a program that prints several
    /// ends with its error.
    pub output: String,
}
impl HealthCheck {
    pub const OUTPUT_MAX: usize = 200;

    pub fn new(at: crate::Timestamp, exit_code: i32, output: &str) -> Self {
        let line = output.lines().map(str::trim).rfind(|line| !line.is_empty());
        let output = line
            .unwrap_or_default()
            .chars()
            .filter(|c| !c.is_control())
            .take(Self::OUTPUT_MAX)
            .collect();
        Self {
            at,
            exit_code,
            output,
        }
    }
    pub fn passed(&self) -> bool {
        self.exit_code == 0
    }
}

/// How a service's last run ended when it did not end well (D26), in the
/// same words for every backend.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum LastExit {
    /// The program exited with this code.
    Exited { code: i32 },
    /// It was killed for using more memory than its limit.
    OutOfMemory,
    /// It was killed by a signal (or its core dumped, or a watchdog fired).
    Killed,
    /// Starting or stopping it took longer than allowed.
    TimedOut,
}

/// What a backend may know of a running service besides its state (D26):
/// every field optional, filled from a structured source when the backend
/// can read it, and never inferred.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ServiceFacts {
    /// The health check's result; `None` without one or when not reported.
    pub health: Option<Health>,
    /// Health checks that failed in a row.
    pub failing_streak: Option<u32>,
    /// The newest run of the health check.
    pub last_check: Option<HealthCheck>,
    /// Restarts since the service was last started.
    pub restarts: Option<u32>,
    /// When the running container started.
    pub started_at: Option<crate::Timestamp>,
    /// How the last run ended, when it did not end well.
    pub last_exit: Option<LastExit>,
    /// Memory the service uses now, in bytes.
    pub memory_bytes: Option<u64>,
    /// CPU time the service used since it started, in nanoseconds.
    pub cpu_nanos: Option<u64>,
    /// Processes and threads it runs now.
    pub tasks: Option<u64>,
}
