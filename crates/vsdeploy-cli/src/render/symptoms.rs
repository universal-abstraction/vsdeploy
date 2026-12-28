//! What a service or a build printed when it failed, as errors, `operation
//! show` and `status` quote it.
use vsdeploy_domain::{
    status::HealthCheck,
    symptom::{Symptom, Trouble},
};

/// Under each service or artifact what it printed, and before it what its
/// health check said, indented by `indent`.
pub(super) fn quoted(symptoms: &[Symptom], indent: &str) -> Vec<String> {
    let mut lines = Vec::new();
    for symptom in symptoms {
        let name = &symptom.subject;
        if let Some(check) = &symptom.check {
            let colon = if check.output.is_empty() { "" } else { ":" };
            lines.push(format!(
                "{indent}the health check of {name} exited with {}{colon}",
                check.exit_code
            ));
            if !check.output.is_empty() {
                lines.push(format!("{indent}  {}", check.output));
            }
        }
        if !symptom.output.is_empty() {
            let speaker = match symptom.trouble {
                Trouble::WasNotBuilt => format!("the build of {name}"),
                Trouble::DidNotStart
                | Trouble::DidNotBecomeHealthy
                | Trouble::DidNotKeepRunning => name.to_string(),
            };
            lines.push(format!("{indent}{speaker} says:"));
            let output = symptom.output.iter();
            lines.extend(output.map(|line| format!("{indent}  {line}")));
        }
    }
    lines
}

/// A failed run of a health check in one line: `exited with 1: connection
/// refused`.
pub(super) fn check_words(check: &HealthCheck) -> String {
    if check.output.is_empty() {
        format!("exited with {}", check.exit_code)
    } else {
        format!("exited with {}: {}", check.exit_code, check.output)
    }
}
