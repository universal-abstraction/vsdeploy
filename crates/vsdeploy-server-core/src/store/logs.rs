//! Operation logs: `logs/OPERATION_ID.log`, mode 0600, plain UTF-8 text lines
//! `TIME TEXT` with TIME in UTC (RFC 3339, milliseconds). A log holds at most
//! [`LOG_MAX_BYTES`]; then one truncation line is written and later lines are
//! dropped. Writing a log never fails an operation: after an I/O error the log
//! stops and the operation goes on. A writer syncs the log to disk when it
//! closes it, so the log of a finished operation survives a power loss.
use super::{StoreError, StoreRoot, files};
use std::{
    fs::{File, OpenOptions},
    io::{ErrorKind, Read, Seek, SeekFrom, Write},
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};
use vsdeploy_domain::{OperationId, once::LOG_FULL};

/// Largest operation log.
pub(crate) const LOG_MAX_BYTES: u64 = 16 * 1024 * 1024;
/// Room kept at the end of a log for the truncation line.
const MARKER_ROOM: u64 = 128;

impl StoreRoot {
    pub(crate) fn log(&self, operation: OperationId) -> PathBuf {
        self.logs().join(format!("{operation}.log"))
    }
}

/// An open operation log, appended to.
pub(crate) struct OperationLog {
    file: Option<File>,
    written: u64,
    limit: u64,
}
impl OperationLog {
    pub(crate) fn open(root: &StoreRoot, operation: OperationId) -> Result<Self, StoreError> {
        Self::open_with_limit(root, operation, LOG_MAX_BYTES)
    }

    /// A log that keeps nothing: the `Work` of reads, which belong to no
    /// operation and whose output may be private (bounded logs).
    pub(crate) fn discard() -> Self {
        Self {
            file: None,
            written: 0,
            limit: 0,
        }
    }

    pub(crate) fn open_with_limit(
        root: &StoreRoot,
        operation: OperationId,
        limit: u64,
    ) -> Result<Self, StoreError> {
        let path = root.log(operation);
        let file = OpenOptions::new()
            .append(true)
            .create(true)
            .mode(files::PRIVATE_FILE)
            .open(&path)
            .map_err(files::io("cannot open", &path))?;
        let written = file
            .metadata()
            .map_err(files::io("cannot read", &path))?
            .len();
        if written == 0 {
            // The new log's entry must outlive a crash; like a failed write,
            // a failed sync never fails the operation.
            let _ = files::sync_dir(&root.logs());
        }
        let budget = limit.saturating_sub(MARKER_ROOM);
        Ok(Self {
            // A log filled up to its budget was truncated by an earlier writer.
            file: (written < budget).then_some(file),
            written,
            limit,
        })
    }

    /// Append one line; control characters other than tab become spaces. The
    /// line that does not fit is cut, followed by the truncation line, and the
    /// log stays closed, also for later writers.
    pub(crate) fn line(&mut self, text: &str) {
        let text: String = text
            .chars()
            .map(|c| if c.is_control() && c != '\t' { ' ' } else { c })
            .collect();
        let line = format!("{} {text}\n", rfc3339(SystemTime::now()));
        let budget = self.limit.saturating_sub(MARKER_ROOM);
        let room = usize::try_from(budget.saturating_sub(self.written)).unwrap_or(usize::MAX);
        if line.len() <= room {
            self.write(line.as_bytes());
            self.written = self.written.saturating_add(line.len() as u64);
            return;
        }
        let mut cut = room.saturating_sub(1);
        while !line.is_char_boundary(cut) {
            cut -= 1;
        }
        if cut > 0 {
            self.write(format!("{}\n", &line[..cut]).as_bytes());
        }
        let marker = format!(
            "{} {LOG_FULL}{} bytes\n",
            rfc3339(SystemTime::now()),
            self.limit
        );
        self.write(marker.as_bytes());
        // Closed here, so synced here.
        if let Some(file) = self.file.take() {
            let _ = file.sync_data();
        }
    }

    fn write(&mut self, bytes: &[u8]) {
        let failed = self
            .file
            .as_mut()
            .is_some_and(|file| file.write_all(bytes).is_err());
        if failed {
            self.file = None;
        }
    }
}

impl Drop for OperationLog {
    fn drop(&mut self) {
        if let Some(file) = &self.file {
            // Like a failed write, a failed sync never fails the operation.
            let _ = file.sync_data();
        }
    }
}

/// At most `max` bytes of an operation's log from `offset`, and the log's
/// length when it was read. An operation that wrote no log has an empty one.
pub(crate) fn read_part(
    root: &StoreRoot,
    operation: OperationId,
    offset: u64,
    max: u64,
) -> Result<(Vec<u8>, u64), StoreError> {
    let path = root.log(operation);
    let mut file = match File::open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok((Vec::new(), 0)),
        Err(error) => return Err(files::io("cannot open", &path)(error)),
    };
    let length = file
        .metadata()
        .map_err(files::io("cannot read", &path))?
        .len();
    let start = offset.min(length);
    file.seek(SeekFrom::Start(start))
        .map_err(files::io("cannot read", &path))?;
    let mut bytes = Vec::new();
    file.take(max.min(length - start))
        .read_to_end(&mut bytes)
        .map_err(files::io("cannot read", &path))?;
    Ok((bytes, length))
}

/// `YYYY-MM-DDTHH:MM:SS.mmmZ` of a system time (UTC, proleptic Gregorian).
pub(crate) fn rfc3339(time: SystemTime) -> String {
    let millis = time
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis());
    vsdeploy_domain::Timestamp::from_unix_millis(u64::try_from(millis).unwrap_or(u64::MAX))
        .rfc3339()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::testing::Fixture;
    use std::{os::unix::fs::PermissionsExt, time::Duration};

    #[test]
    fn times_are_written_in_utc() {
        let at = |seconds: u64, millis: u64| {
            rfc3339(UNIX_EPOCH + Duration::from_secs(seconds) + Duration::from_millis(millis))
        };
        assert_eq!(at(0, 0), "1970-01-01T00:00:00.000Z");
        assert_eq!(at(951_782_400, 7), "2000-02-29T00:00:00.007Z");
        assert_eq!(at(1_794_830_400, 999), "2026-11-16T12:00:00.999Z");
        assert_eq!(at(4_107_542_399, 0), "2100-02-28T23:59:59.000Z");
    }

    #[test]
    fn a_log_is_private_one_line_per_entry_and_bounded() {
        let fixture = Fixture::new();
        let root = fixture.store.root();
        let operation = OperationId::generate();
        let mut log = OperationLog::open_with_limit(root, operation, 250).unwrap();
        log.line("first\nline");
        log.line("second");
        log.line(&"x".repeat(100));
        log.line("dropped");
        let path = root.log(operation);
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines.len(), 4, "{text}");
        assert_eq!(&lines[0][25..], "first line");
        assert_eq!(&lines[1][25..], "second");
        assert!(lines[2][25..].chars().all(|c| c == 'x'), "{text}");
        assert_eq!(&lines[3][25..], "log truncated at 250 bytes");
        assert!(text.len() <= 250, "{}", text.len());
        let mut reopened = OperationLog::open_with_limit(root, operation, 250).unwrap();
        reopened.line("after reopening");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    }
}
