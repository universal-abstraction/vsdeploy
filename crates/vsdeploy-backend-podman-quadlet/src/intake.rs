//! What this backend refuses of a Project before anything is published: values
//! that Podman would read differently than the manifest means them. These rules
//! are not in the parsers, so a Release published before a rule still renders.
use crate::{SECTION, document::PodmanQuadletDeployment};
use vsdeploy_backend::BackendError;
use vsdeploy_domain::{
    Argv, LogicalName,
    manifest::{ProjectSections, Service},
};

pub(crate) fn check(
    sections: &ProjectSections,
    native: &PodmanQuadletDeployment,
) -> Result<(), BackendError> {
    for (name, service) in sections.services() {
        if let Some(health) = service.healthcheck() {
            health_test(name, health.test())?;
        }
        mount_paths(name, service)?;
        for (key, value) in native.extras(name) {
            if value.ends_with('\\') {
                return Err(BackendError::refused(format!(
                    "{SECTION}.services.{name}.container.{}: a value cannot end with a backslash",
                    key.name()
                )));
            }
        }
    }
    Ok(())
}

/// Podman takes the first word `CMD`, `CMD-SHELL` or `NONE` for a keyword of
/// its own, and gives a single word with spaces to a shell.
fn health_test(name: &LogicalName, test: &Argv) -> Result<(), BackendError> {
    let refused = |problem: String, words: &[String]| {
        let instead = if words.is_empty() {
            "give the program and its arguments".to_owned()
        } else {
            let list = serde_json::to_string(words).unwrap_or_default();
            format!("write test = {list}")
        };
        Err(BackendError::refused(format!(
            "services.{name}.healthcheck.test: {problem}; {instead}"
        )))
    };
    let shell = |script: String| ["sh".to_owned(), "-c".to_owned(), script];
    let (first, rest) = (test.program(), test.args());
    match first.to_ascii_uppercase().as_str() {
        "CMD" => refused(
            format!("it is an argument list, without the {first} that Compose writes first"),
            rest,
        ),
        "CMD-SHELL" if rest.is_empty() => refused(format!("{first} is not a program"), rest),
        "CMD-SHELL" => refused(
            format!("it is an argument list, without {first}; a shell is a program like any other"),
            &shell(rest.join(" ")),
        ),
        "NONE" => Err(BackendError::refused(format!(
            "services.{name}.healthcheck.test: {first} is not a program; leave `healthcheck` out \
             for a service without one"
        ))),
        _ if rest.is_empty() && first.contains(char::is_whitespace) => refused(
            "it is an argument list, and its only word has spaces".to_owned(),
            &shell(first.to_owned()),
        ),
        _ => Ok(()),
    }
}

/// Nothing in a manifest is expanded, so a `$` in a path is a variable someone
/// expects to be: the data would end up in a directory with that literal name.
fn mount_paths(name: &LogicalName, service: &Service) -> Result<(), BackendError> {
    let paths = service
        .volumes()
        .iter()
        .map(|(volume, path)| (format!("volumes.{volume}"), path))
        .chain(
            service
                .configs()
                .iter()
                .map(|(config, path)| (format!("configs.{config}"), path)),
        )
        .chain(
            service
                .tmpfs()
                .keys()
                .map(|path| ("tmpfs".to_owned(), path)),
        );
    for (field, path) in paths {
        if path.as_str().contains('$') {
            return Err(BackendError::refused(format!(
                "services.{name}.{field}: {path} has a `$`, but variables in the manifest are not \
                 expanded; write the path itself"
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::PodmanQuadlet;
    use vsdeploy_backend::Definitions as _;
    use vsdeploy_domain::manifest::ProjectManifest;

    /// The intake's answer to a service `web` with `fields`, then `rest`.
    fn answer(fields: &str, rest: &str) -> String {
        let manifest = format!(
            r#"schema = 4
[project]
name = "shop"
version = "1.0.0"
[sources]
include = ["deploy/**"]
[artifacts.web]
kind = "oci-image"
build = {{ pull = "pinned", memory = "512m", cpus = 1 }}
[configs."web.env"]
example = "deploy/web.env.example"
[resources.data]
storage = {{ type = "volume" }}
[services.web]
artifact = "web"
limits = {{ memory = "128m" }}
{fields}
{rest}
"#
        );
        let definition = ProjectManifest::parse(manifest.as_bytes())
            .unwrap()
            .into_definition()
            .unwrap();
        PodmanQuadlet
            .check_section(definition.deployment(), definition.sections())
            .map_or_else(|error| error.to_string(), |()| "accepted".to_owned())
    }

    #[test]
    fn a_health_check_written_the_compose_way_is_refused_with_its_replacement() {
        let health = |test: &str| answer(&format!("healthcheck = {{ test = {test} }}"), "");
        for (test, instead) in [
            (r#"["CMD", "curl", "-f"]"#, r#"write test = ["curl","-f"]"#),
            (
                r#"["CMD-SHELL", "a || exit 1"]"#,
                r#"write test = ["sh","-c","a || exit 1"]"#,
            ),
            (r#"["a || b"]"#, r#"write test = ["sh","-c","a || b"]"#),
            (r#"["cmd"]"#, "give the program and its arguments"),
            (r#"["NONE"]"#, "leave `healthcheck` out"),
        ] {
            let answer = health(test);
            assert!(
                answer.contains("services.web.healthcheck.test") && answer.contains(instead),
                "{test}: {answer}"
            );
        }
        for test in [r#"["/bin/check"]"#, r#"["sh", "-c", "a || b"]"#] {
            assert_eq!(health(test), "accepted", "{test}");
        }
    }

    #[test]
    fn a_variable_in_a_mount_path_is_refused_and_one_in_a_command_is_text() {
        for (fields, field) in [
            (r#"volumes = { data = "/data/${NAME}" }"#, "volumes.data"),
            (
                r#"configs = { "web.env" = "/etc/$NAME" }"#,
                "configs.web.env",
            ),
            (r#"tmpfs = { "/run/$NAME" = "16m" }"#, "tmpfs"),
        ] {
            let answer = answer(fields, "");
            assert!(
                answer.contains(&format!("services.web.{field}"))
                    && answer.contains("not expanded"),
                "{fields}: {answer}"
            );
        }
        assert_eq!(
            answer(r#"command = ["sh", "-c", "echo $NAME"]"#, ""),
            "accepted"
        );
    }

    #[test]
    fn a_backend_key_that_would_join_the_next_line_is_refused() {
        let extras = |value: &str| {
            answer(
                "",
                &format!(
                    "[deployments.podman-quadlet]\nschema = 2\n\
                     services.web.container = {{ WorkingDir = '{value}' }}"
                ),
            )
        };
        assert!(extras("/srv\\").contains("services.web.container.WorkingDir"));
        assert_eq!(extras("/srv"), "accepted");
    }
}
