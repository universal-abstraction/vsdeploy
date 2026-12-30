//! A command run once in a new container of a service: an operation like any
//! other, whose log has what the command prints.
use crate::{
    error::{Result, WorkspaceError},
    history,
    link::Link,
    operations::OperationAnswer,
    releases, settings,
};
use vsdeploy_domain::{
    InstallationId,
    once::{LOG_FULL, Printed},
    operation::command::Run,
};
use vsdeploy_protocol::{ActiveView, OperationView, PageLimit, ReleaseSummary};

/// What the log of the operation says about the command's output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Said<'a> {
    Printed(&'a Printed<&'a str>),
    /// The log is full: what the command prints from here on is not kept.
    Full,
}

/// The version a command of an Installation runs in, and the newest Release
/// of the Project when that is a later one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledVersion {
    pub active: Option<ActiveView>,
    pub newer: Option<ReleaseSummary>,
}

pub async fn version(link: &mut Link, installation: InstallationId) -> Result<InstalledVersion> {
    let Some(active) = settings::of(link, installation).await?.summary.active else {
        return Ok(InstalledVersion {
            active: None,
            newer: None,
        });
    };
    let newest = releases::list(link, PageLimit::ONE, None).await?.releases;
    let newer = newest
        .into_iter()
        .find(|newest| newest.sequence > active.release_sequence);
    Ok(InstalledVersion {
        active: Some(active),
        newer,
    })
}

/// Have the server run the command; the answer is the accepted operation.
pub async fn run(link: &mut Link, command: Run) -> Result<OperationAnswer> {
    link.run(command, false).await
}

/// Tell `said` what the command prints while it runs, until the operation
/// has finished; the answer has its outcome. The command goes on without
/// this machine when the wait ends early.
pub async fn follow(
    link: &mut Link,
    accepted: OperationView,
    mut said: impl FnMut(Said<'_>),
) -> Result<OperationAnswer> {
    let mut lines = Lines::default();
    let mut sink = |bytes: &[u8]| -> Result<()> {
        lines.read(bytes, &mut said);
        Ok(())
    };
    let interrupt = link.interrupt.clone();
    let logged = history::operation_log(link, accepted.operation, true, &mut sink);
    match interrupt.or(logged).await {
        Some(Ok(answer)) => Ok(answer),
        Some(Err(error)) => Err(WorkspaceError::WaitLost {
            target: link.target().clone(),
            operation: Box::new(accepted),
            source: Box::new(error),
        }),
        None => Err(WorkspaceError::Detached {
            id: accepted.operation,
            target: link.target().clone(),
            last: Some(Box::new(accepted)),
        }),
    }
}

/// The lines of a log that arrives in parts.
#[derive(Default)]
struct Lines {
    begun: Vec<u8>,
}
impl Lines {
    fn read(&mut self, bytes: &[u8], said: &mut impl FnMut(Said<'_>)) {
        for part in bytes.split_inclusive(|byte| *byte == b'\n') {
            self.begun.extend_from_slice(part);
            if self.begun.pop_if(|last| *last == b'\n').is_some() {
                tell(&String::from_utf8_lossy(&self.begun), said);
                self.begun.clear();
            }
        }
    }
}

/// One line of the log, `TIME TEXT`.
fn tell(line: &str, said: &mut impl FnMut(Said<'_>)) {
    let Some((_, text)) = line.split_once(' ') else {
        return;
    };
    if let Some(printed) = Printed::of(text) {
        said(Said::Printed(&printed));
    } else if text.starts_with(LOG_FULL) {
        said(Said::Full);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vsdeploy_domain::logs::LogStream;

    #[test]
    fn a_log_in_parts_tells_the_output_and_nothing_else() {
        let log = "T $ run it\nT 1| ж one\nT 2+ half\nT | not the command's\nT 1| \n\
                   T log truncated at 5 bytes\nT exit 0 after 0.1 s\n";
        let mut told = String::new();
        let mut lines = Lines::default();
        for byte in log.as_bytes() {
            lines.read(&[*byte], &mut |said| match said {
                Said::Printed(printed) => {
                    let stream = match printed.stream {
                        LogStream::Stdout => "out",
                        LogStream::Stderr => "err",
                    };
                    told.push_str(stream);
                    told.push(':');
                    told.push_str(printed.text);
                    told.push_str(if printed.whole { "\n" } else { "" });
                }
                Said::Full => told.push_str("full\n"),
            });
        }
        assert_eq!(told, "out:ж one\nerr:halfout:\nfull\n");
    }
}
