//! The boundary between the core and its backends (D41): only the registry
//! depends on a concrete backend, and no other crate speaks of one's
//! mechanisms, not even in a comment or a test.

#[cfg(test)]
mod tests {
    use std::{
        collections::BTreeMap,
        path::{Path, PathBuf},
    };

    const REGISTRY: &str = "vsdeploy-backends";
    const BACKEND_PREFIX: &str = "vsdeploy-backend-";
    /// The binaries, which take their backend from the registry.
    const FRONT_ENDS: [&str; 2] = ["vsdeploy-cli", "vsdeploy-server"];
    /// Mechanisms of the backends there are. A new backend adds its own.
    const WORDS: [&str; 8] = [
        "podman",
        "quadlet",
        "systemd",
        "systemctl",
        "journald",
        "journalctl",
        "loginctl",
        "linger",
    ];
    /// The names of a backend kind: data that the core stores and prints.
    const KINDS: [&str; 2] = ["podman-quadlet", "PodmanQuadlet"];

    /// Every crate of the workspace by its directory name.
    fn crates() -> BTreeMap<String, PathBuf> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let found: BTreeMap<_, _> = std::fs::read_dir(root)
            .unwrap()
            .map(|entry| entry.unwrap())
            .filter(|entry| entry.path().join("Cargo.toml").is_file())
            .map(|entry| (entry.file_name().into_string().unwrap(), entry.path()))
            .collect();
        assert!(found.contains_key(REGISTRY) && found.contains_key("vsdeploy-domain"));
        found
    }

    fn is_backend(name: &str) -> bool {
        name.starts_with(BACKEND_PREFIX)
    }

    #[test]
    fn only_the_registry_depends_on_a_concrete_backend() {
        for (name, path) in crates() {
            let text = std::fs::read_to_string(path.join("Cargo.toml")).unwrap();
            let manifest: toml::Table = toml::from_str(&text).unwrap();
            assert!(
                !manifest.contains_key("target"),
                "{name}: this test does not read dependencies by target"
            );
            let dependencies = |table: &str| -> Vec<String> {
                manifest
                    .get(table)
                    .and_then(toml::Value::as_table)
                    .into_iter()
                    .flat_map(toml::Table::keys)
                    .cloned()
                    .collect()
            };
            for table in ["dependencies", "dev-dependencies", "build-dependencies"] {
                for dependency in dependencies(table) {
                    assert!(
                        !is_backend(&dependency) || name == REGISTRY,
                        "{name} has {dependency} in [{table}]; take it from {REGISTRY}"
                    );
                }
            }
            assert_eq!(
                dependencies("dependencies").iter().any(|d| d == REGISTRY),
                FRONT_ENDS.contains(&name.as_str()),
                "{name}: exactly {FRONT_ENDS:?} take a backend from {REGISTRY}"
            );
        }
    }

    #[test]
    fn the_core_does_not_speak_of_a_backends_mechanisms() {
        let mut found = Vec::new();
        for (name, path) in crates() {
            if name == REGISTRY || is_backend(&name) {
                continue;
            }
            for file in ["src", "tests"]
                .iter()
                .flat_map(|part| files(&path.join(part)))
            {
                let text = std::fs::read_to_string(&file).unwrap();
                for (index, line) in text.lines().enumerate() {
                    let line = KINDS
                        .iter()
                        .fold(line.to_owned(), |line, kind| line.replace(kind, ""))
                        .to_lowercase();
                    for word in WORDS.iter().filter(|word| line.contains(**word)) {
                        let shown = file.strip_prefix(path.parent().unwrap()).unwrap();
                        found.push(format!("{}:{}: {word}", shown.display(), index + 1));
                    }
                }
            }
        }
        assert!(
            found.is_empty(),
            "words of a concrete backend in the core:\n{}",
            found.join("\n")
        );
    }

    /// Every file under `directory`, which may not exist.
    fn files(directory: &Path) -> Vec<PathBuf> {
        let Ok(entries) = std::fs::read_dir(directory) else {
            return Vec::new();
        };
        let mut found = Vec::new();
        for entry in entries {
            let path = entry.unwrap().path();
            if path.is_dir() {
                found.extend(files(&path));
            } else {
                found.push(path);
            }
        }
        found.sort();
        found
    }
}
