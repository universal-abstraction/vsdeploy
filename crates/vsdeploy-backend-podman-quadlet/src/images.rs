//! Store images (D22): builds with pinned base images, registry images
//! pulled by digest, the Store's image list and removal of its images. Every
//! command runs through the core's `Work`.
use crate::{
    containerfile, inspect, leftovers,
    runtime::{run, succeed},
};
use std::time::Duration;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};
use vsdeploy_backend::{
    BackendError, BuildRequest, Built, Completed, NativeCommand, RuntimeAccount, StoredImage, Work,
};
use vsdeploy_domain::{
    Digest, Hasher, LogicalName, OperationId, StoreId,
    manifest::{ArtifactSource, BuildContext, BuildSpec, ImageReference, PullPolicy},
    release::ArtifactIdentity,
    symptom::{Symptom, Trouble},
};

const STORE_LABEL: &str = "io.vsdeploy.store";
const OPERATION_LABEL: &str = "io.vsdeploy.operation";
const CPU_PERIOD: f64 = 100_000.0;

/// Time limit of a pull or build whose manifest sets none.
const LONG_STEP: Duration = Duration::from_hours(1);

/// How much of the end of a build's output is read to say why it failed.
const BUILD_TOLD_BYTES: usize = 8 * 1024;

/// Builds `podman` commands for one Store with the environment rootless Podman
/// needs: the runtime account's runtime directory and user bus (D18).
#[derive(Clone, Debug)]
pub(crate) struct Podman {
    store: StoreId,
    env: [(String, String); 2],
}
impl Podman {
    pub(crate) fn new(account: &RuntimeAccount, store: StoreId) -> Self {
        Self {
            store,
            env: crate::launcher::user_manager_env(account),
        }
    }
    fn command(&self) -> NativeCommand {
        self.env
            .iter()
            .fold(NativeCommand::new("podman"), |command, (key, value)| {
                command.env(key, value)
            })
    }
    /// `podman build` of `recipe`, labelled with the Store and the
    /// operation, writing the new image's ID to `iidfile`; the caller adds
    /// options and then the context directory.
    fn build(&self, operation: OperationId, recipe: &str, iidfile: &str) -> NativeCommand {
        self.command()
            .args(["build", "--pull=never", "--force-rm=true"])
            .arg(format!("--label={STORE_LABEL}={}", self.store))
            .arg(format!("--label={OPERATION_LABEL}={operation}"))
            .arg(format!(
                "--cgroup-parent={}",
                leftovers::build_slice(operation)
            ))
            .arg(format!("--iidfile={iidfile}"))
            .arg(format!("--file={recipe}"))
    }
    /// The name an image of this Store carries. `podman image prune` removes
    /// every unused image without one, and an image of an earlier or a stopped
    /// Release is unused. It follows from the ID, so an image has one name
    /// however often it is given.
    fn name_of(&self, id: Digest) -> String {
        format!("localhost/vsdeploy/{}:{id}", self.store)
    }
}

fn failure(work: &mut dyn Work, action: &str, detail: &dyn std::fmt::Display) -> BackendError {
    work.note(&format!("{action}: {detail}"));
    BackendError::failed_with(action, detail)
}

/// `sha256:HEX` or `HEX` as Podman prints image IDs.
pub(crate) fn image_id(text: &str) -> Option<Digest> {
    let text = text.trim();
    text.strip_prefix("sha256:").unwrap_or(text).parse().ok()
}

fn text_path(path: &Path) -> Result<&str, BackendError> {
    path.to_str()
        .ok_or_else(|| BackendError::failed("using a non-UTF-8 workspace path"))
}

/// The image ID of an external image, pulled first if `pull` asks for it.
fn external_image(
    podman: &Podman,
    image: &str,
    pull: PullPolicy,
    timeout: Option<Duration>,
    work: &mut dyn Work,
) -> Result<Digest, BackendError> {
    let present = match pull {
        PullPolicy::Pinned => {
            let exists = podman.command().args(["image", "exists", image]);
            match run(work, &exists, "base image lookup")?.code {
                Some(0) => true,
                Some(1) => false,
                other => {
                    let detail = format!("{image}: unexpected exit code {other:?}");
                    return Err(failure(work, "base image lookup", &detail));
                }
            }
        }
        PullPolicy::Refresh => false,
    };
    if !present {
        let pull = podman
            .command()
            .args(["pull", "--quiet", image])
            .timeout(timeout.unwrap_or(LONG_STEP));
        succeed(work, &pull, "base image pull")?;
    }
    let inspect = podman
        .command()
        .args(["image", "inspect", "--format={{.Id}}", image])
        .capture_output();
    let output = succeed(work, &inspect, "base image inspection")?.output;
    String::from_utf8(output)
        .ok()
        .as_deref()
        .and_then(image_id)
        .ok_or_else(|| {
            failure(
                work,
                "base image inspection",
                &format!("{image}: no image ID"),
            )
        })
}

/// A Containerfile with every base image resolved to its ID.
struct Recipe {
    pinned: String,
    /// It `ADD`s a URL or a repository, which no build key covers.
    remote: bool,
}

/// Read the Containerfile and resolve its base images, pulling as the policy
/// says.
fn pinned_recipe(
    podman: &Podman,
    request: &BuildRequest<'_>,
    spec: &BuildSpec,
    work: &mut dyn Work,
) -> Result<Recipe, BackendError> {
    let file = spec.file();
    let text = std::fs::read_to_string(request.sources.join(file.as_str()))
        .map_err(|error| failure(work, "reading the Containerfile", &error))?;
    let refused = |error| BackendError::refused(format!("{file}: {error}"));
    let mut resolved = BTreeMap::new();
    for image in containerfile::base_images(&text, spec.pull()).map_err(refused)? {
        let id = external_image(podman, &image, spec.pull(), spec.timeout(), work)?;
        work.note(&format!("base image {image} resolved to {id}"));
        resolved.insert(image, id);
    }
    Ok(Recipe {
        pinned: containerfile::pin(&text, &resolved).map_err(refused)?,
        remote: containerfile::reads_remote_sources(&text).map_err(refused)?,
    })
}

/// Bumped whenever what vsd hands to a build changes what the build produces,
/// so no key of an earlier recipe matches (D24).
const RECIPE_VERSION: &[u8] = b"vsdeploy podman build 1";

/// The digest of length-prefixed fields: two field lists never share an input.
fn key_of<'a>(fields: impl IntoIterator<Item = &'a [u8]>) -> Digest {
    let mut hasher = Hasher::default();
    for field in fields {
        hasher.update(&(field.len() as u64).to_le_bytes());
        hasher.update(field);
    }
    hasher.finish()
}

/// The build key of a source build (D24): the recipe version, the
/// Containerfile's path and pinned text, the context, and the path, mode and
/// digest of every snapshot file under the context. Build limits do not
/// change the result and are not part of it.
fn source_key(request: &BuildRequest<'_>, spec: &BuildSpec, pinned: &str) -> Digest {
    let context = match spec.context() {
        BuildContext::ProjectRoot => None,
        BuildContext::Directory(directory) => Some(directory.as_str()),
    };
    let inside = |path: &str| {
        context.is_none_or(|directory| {
            path.strip_prefix(directory)
                .is_some_and(|rest| rest.starts_with('/'))
        })
    };
    let mut fields: Vec<Vec<u8>> = vec![
        RECIPE_VERSION.to_vec(),
        b"build".to_vec(),
        spec.file().as_str().as_bytes().to_vec(),
        context.unwrap_or("").as_bytes().to_vec(),
        pinned.as_bytes().to_vec(),
    ];
    for (path, entry) in request.inventory.files() {
        if inside(path.as_str()) {
            fields.push(path.as_str().as_bytes().to_vec());
            fields.push(entry.mode().bits().to_le_bytes().to_vec());
            fields.push(entry.digest().as_bytes().to_vec());
        }
    }
    key_of(fields.iter().map(Vec::as_slice))
}

/// The recorded identity of `key`, if the core offered it.
fn reused(request: &BuildRequest<'_>, key: Option<Digest>, work: &mut dyn Work) -> Option<Built> {
    let key = key?;
    let identity = *request.reuse.get(&key)?;
    work.note(&format!(
        "artifact {}: build key {key} is recorded; reusing image {}",
        request.artifact,
        identity.image_digest()
    ));
    Some(Built {
        identity,
        key: Some(key),
        reused: true,
    })
}

fn write_recipe(scratch: &Path, text: &str, work: &mut dyn Work) -> Result<String, BackendError> {
    let path = scratch.join("Containerfile");
    std::fs::write(&path, text)
        .map_err(|error| failure(work, "writing the pinned Containerfile", &error))?;
    Ok(text_path(&path)?.to_owned())
}

/// The build of a Containerfile from the sources, with the manifest's limits.
fn source_build(
    podman: &Podman,
    request: &BuildRequest<'_>,
    spec: &BuildSpec,
    recipe: &str,
    iidfile: &str,
) -> Result<NativeCommand, BackendError> {
    let context = match spec.context() {
        BuildContext::ProjectRoot => request.sources.to_path_buf(),
        BuildContext::Directory(directory) => request.sources.join(directory.as_str()),
    };
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "CpuLimit is in (0, 64], so the quota is a positive integer below 6.4 million"
    )]
    let quota = (spec.cpus().get() * CPU_PERIOD).round() as u32;
    let mut command = podman.build(request.operation, recipe, iidfile);
    if request.no_cache {
        command = command.arg("--no-cache");
    }
    Ok(command
        .arg(format!("--memory={}", spec.memory().as_str()))
        .arg(format!("--cpu-period={CPU_PERIOD}"))
        .arg(format!("--cpu-quota={quota}"))
        .arg(text_path(&context)?)
        .timeout(spec.timeout().unwrap_or(LONG_STEP)))
}

/// A registry image, pulled by its digest and given the Store's labels by a
/// build that adds nothing else: its content is the registry image's, and the
/// Store owns the labelled copy, not the shared pulled image.
fn registry_image(
    podman: &Podman,
    request: &BuildRequest<'_>,
    reference: &ImageReference,
    iidfile: &str,
    work: &mut dyn Work,
) -> Result<NativeCommand, BackendError> {
    let id = external_image(podman, reference.as_str(), PullPolicy::Pinned, None, work)?;
    work.note(&format!("image {reference} resolved to {id}"));
    let recipe = write_recipe(request.scratch, &format!("FROM {id}\n"), work)?;
    Ok(podman
        .build(request.operation, &recipe, iidfile)
        .arg(text_path(request.scratch)?))
}

pub(crate) fn build(
    podman: &Podman,
    request: &BuildRequest<'_>,
    work: &mut dyn Work,
) -> Result<Built, BackendError> {
    let iidfile = request.scratch.join("image.iid");
    let iid = text_path(&iidfile)?;
    let (key, command) = match request.source {
        ArtifactSource::Build(spec) => {
            let recipe = pinned_recipe(podman, request, spec, work)?;
            let key = if recipe.remote {
                work.note(&format!(
                    "artifact {}: the Containerfile ADDs a remote source, so it is built every time",
                    request.artifact
                ));
                None
            } else {
                Some(source_key(request, spec, &recipe.pinned))
            };
            if let Some(found) = reused(request, key, work) {
                return Ok(found);
            }
            let file = write_recipe(request.scratch, &recipe.pinned, work)?;
            let command = source_build(podman, request, spec, &file, iid)?;
            (key, command)
        }
        ArtifactSource::Image(reference) => {
            let key = Some(key_of([
                RECIPE_VERSION,
                b"image".as_slice(),
                reference.as_str().as_bytes(),
            ]));
            if let Some(found) = reused(request, key, work) {
                return Ok(found);
            }
            (key, registry_image(podman, request, reference, iid, work)?)
        }
    };
    let command = command.keep_log_tail(BUILD_TOLD_BYTES);
    let completed = run(work, &command, "image build")?;
    if !completed.success() {
        return Err(not_built(request.artifact, &completed));
    }
    let id = std::fs::read_to_string(&iidfile)
        .ok()
        .as_deref()
        .and_then(image_id)
        .ok_or_else(|| failure(work, "image build", &"no image ID file"))?;
    let info = inspect::read(podman.command(), id, work)?
        .ok_or_else(|| failure(work, "image build", &format!("image {id} is missing")))?;
    give_name(podman, id, work)?;
    Ok(Built {
        identity: ArtifactIdentity::new(id, info.content),
        key,
        reused: false,
    })
}

/// Why an image was not built, with the end of what the build printed.
fn not_built(artifact: &LogicalName, completed: &Completed) -> BackendError {
    let lines: Vec<String> = completed.log_tail.lines().map(str::to_owned).collect();
    // The first line of a cut tail is the end of one.
    let lines = &lines[usize::from(completed.log_tail_cut && lines.len() > 1)..];
    let detail = if completed.code.is_none() {
        "ended by a signal"
    } else {
        lines
            .iter()
            .rev()
            .map(|line| line.trim())
            .find(|line| !line.is_empty())
            .unwrap_or("the build failed")
    };
    BackendError::not_built(
        Symptom::new(artifact.clone(), Trouble::WasNotBuilt).output(lines),
        detail,
    )
}

/// Give an image its name. One that gets none works as well as before names
/// were given, so that is noted and fails nothing.
fn give_name(podman: &Podman, id: Digest, work: &mut dyn Work) -> Result<(), BackendError> {
    let command = podman
        .command()
        .args(["tag", &id.to_string(), &podman.name_of(id)]);
    if !run(work, &command, "image naming")?.success() {
        work.note(&format!(
            "image {id} has no name: `podman image prune` can remove it"
        ));
    }
    Ok(())
}

/// Name those of `images` that have no name of this Store.
pub(crate) fn protect(
    podman: &Podman,
    images: &[Digest],
    work: &mut dyn Work,
) -> Result<(), BackendError> {
    if images.is_empty() {
        return Ok(());
    }
    let list = podman
        .command()
        .args(["image", "ls", "--all", "--no-trunc"])
        .arg(format!("--filter=label={STORE_LABEL}={}", podman.store))
        .arg("--format={{.Repository}}:{{.Tag}}")
        .capture_output();
    let output = succeed(work, &list, "image name listing")?.output;
    let output = String::from_utf8_lossy(&output);
    let named: BTreeSet<&str> = output.lines().map(str::trim).collect();
    for &id in images {
        if !named.contains(podman.name_of(id).as_str()) {
            give_name(podman, id, work)?;
        }
    }
    Ok(())
}

/// The images Podman lists with this Store's label and the operation label
/// each carries, from one list: an image that is not in it is gone or not
/// this Store's, and a list that failed says neither.
fn labelled(
    podman: &Podman,
    work: &mut dyn Work,
) -> Result<BTreeMap<Digest, String>, BackendError> {
    let list = podman
        .command()
        .args(["image", "ls", "--all", "--no-trunc"])
        .arg(format!("--filter=label={STORE_LABEL}={}", podman.store))
        .arg(format!(
            "--format={{{{.ID}}}} {{{{index .Labels \"{OPERATION_LABEL}\"}}}}"
        ))
        .capture_output();
    let output = succeed(work, &list, "image listing")?.output;
    String::from_utf8_lossy(&output)
        .lines()
        .map(|line| {
            let (id, operation) = line.split_once(' ').unwrap_or((line, ""));
            image_id(id)
                .map(|id| (id, operation.trim().to_owned()))
                .ok_or_else(|| failure(work, "image listing", &format!("unexpected line {line:?}")))
        })
        .collect()
}

pub(crate) fn list(podman: &Podman, work: &mut dyn Work) -> Result<Vec<StoredImage>, BackendError> {
    let mut images = Vec::new();
    for (image, operation) in labelled(podman, work)? {
        match operation.parse() {
            Ok(operation) => images.push(StoredImage { image, operation }),
            Err(_) => work.note(&format!("image {image} names no operation; ignored")),
        }
    }
    Ok(images)
}

/// Remove one image. Podman also removes the untagged build-cache parents
/// that no other image needs, and fails if one of them is still used, for
/// example by a working container a killed build left behind; it also fails
/// while a container or a child image uses the image itself. The outcome is
/// decided by whether the image is gone; one still present is kept for a
/// later removal.
fn remove_image(podman: &Podman, id: Digest, work: &mut dyn Work) -> Result<(), BackendError> {
    let id = id.to_string();
    let removal = run(
        work,
        &podman.command().args(["image", "rm", &id]),
        "image removal",
    )?;
    if removal.success() {
        work.note(&format!("removed image {id}"));
        return Ok(());
    }
    let exists = run(
        work,
        &podman.command().args(["image", "exists", &id]),
        "image removal check",
    )?;
    match exists.code {
        Some(1) => {
            work.note(&format!(
                "removed image {id}; Podman kept build-cache parents that are still in use"
            ));
            Ok(())
        }
        Some(0) => {
            work.note(&format!("image {id} is still in use; kept"));
            Ok(())
        }
        code => Err(failure(
            work,
            "image removal check",
            &format!("podman image exists ended with {code:?}"),
        )),
    }
}

pub(crate) fn remove(
    podman: &Podman,
    images: &[Digest],
    work: &mut dyn Work,
) -> Result<(), BackendError> {
    if images.is_empty() {
        return Ok(());
    }
    // Invariant 5: never remove an image without checking its Store label.
    let owned = labelled(podman, work)?;
    for &id in images {
        if owned.contains_key(&id) {
            remove_image(podman, id, work)?;
        } else {
            work.note(&format!(
                "image {id} is already gone or not this Store's; nothing to remove"
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use vsdeploy_backend::{Completed, RunError};
    use vsdeploy_domain::{
        LogicalName, OperationId, RelativePath, StoreId,
        manifest::{ArtifactSource, ProjectManifest},
        source::{FileMode, InventoryEntry, SourceInventory},
    };

    const INSPECTED: &str =
        r#"[{"RootFS":{"Layers":["sha256:1"]},"Config":{"Labels":{"io.vsdeploy.operation":"x"}}}]"#;
    const BASE_IMAGE: &str = "registry.example/python@sha256:1111111111111111111111111111111111111111111111111111111111111111";

    fn store() -> StoreId {
        "00000000-0000-4000-8000-00000000000a".parse().unwrap()
    }

    fn podman() -> Podman {
        let account = RuntimeAccount {
            name: "vsd".into(),
            uid: 1001,
            home: PathBuf::from("/var/lib/vsd"),
        };
        Podman::new(&account, store())
    }

    /// Records every command and answers it with `respond`.
    struct FakeWork<F> {
        respond: F,
        commands: Vec<Vec<String>>,
        described: Vec<NativeCommand>,
        notes: Vec<String>,
    }
    impl<F: FnMut(&NativeCommand) -> Result<Completed, RunError>> FakeWork<F> {
        fn new(respond: F) -> Self {
            Self {
                respond,
                commands: Vec::new(),
                described: Vec::new(),
                notes: Vec::new(),
            }
        }
        /// The second word of each command (`podman build` → `build`, …).
        fn steps(&self) -> Vec<&str> {
            self.commands.iter().map(|c| c[1].as_str()).collect()
        }
    }
    impl<F: FnMut(&NativeCommand) -> Result<Completed, RunError>> Work for FakeWork<F> {
        fn run(&mut self, command: &NativeCommand) -> Result<Completed, RunError> {
            let mut words = vec![command.program().to_owned()];
            words.extend(command.arguments().iter().cloned());
            self.commands.push(words);
            self.described.push(command.clone());
            (self.respond)(command)
        }
        fn note(&mut self, line: &str) {
            self.notes.push(line.to_owned());
        }
        fn wait(&mut self, _: std::time::Duration) -> Result<(), RunError> {
            Ok(())
        }
        fn try_listen(&mut self, _: std::net::SocketAddr) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[allow(
        clippy::unnecessary_wraps,
        reason = "a fake Work answers with the result type of Work::run"
    )]
    fn exited(code: i32, output: &str) -> Result<Completed, RunError> {
        Ok(Completed::new(Some(code), output.as_bytes().to_vec()))
    }

    fn source(pull: &str) -> ArtifactSource {
        source_with(pull, "512m")
    }

    fn source_with(pull: &str, memory: &str) -> ArtifactSource {
        let manifest = format!(
            "schema = 4\n[project]\nname = \"a\"\nversion = \"1\"\n[sources]\ninclude = [\"**\"]\n\
             [artifacts.app]\nkind = \"oci-image\"\n[artifacts.app.build]\npull = \"{pull}\"\n\
             memory = \"{memory}\"\ncpus = 1.5\ncontext = \"app\"\n[services.app]\nartifact = \"app\"\n\
             limits = {{ memory = \"64m\" }}\n"
        );
        let manifest = ProjectManifest::parse(manifest.as_bytes()).unwrap();
        let artifact = &manifest.sections().artifacts()[&LogicalName::new("app").unwrap()];
        artifact.source().clone()
    }

    struct Workspace {
        sources: tempfile::TempDir,
        scratch: tempfile::TempDir,
        source: ArtifactSource,
        name: LogicalName,
        operation: OperationId,
        inventory: SourceInventory,
        reuse: BTreeMap<Digest, ArtifactIdentity>,
        no_cache: bool,
    }
    impl Workspace {
        fn new(pull: &str, recipe: &str) -> Self {
            let sources = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(sources.path().join("deploy")).unwrap();
            std::fs::write(sources.path().join("deploy/Containerfile"), recipe).unwrap();
            let mut workspace = Self {
                sources,
                scratch: tempfile::tempdir().unwrap(),
                source: source(pull),
                name: LogicalName::new("app").unwrap(),
                operation: OperationId::generate(),
                inventory: inventory(&[]),
                reuse: BTreeMap::new(),
                no_cache: false,
            };
            workspace.inventory = inventory(&[
                ("deploy/Containerfile", recipe.as_bytes()),
                ("app/main.py", b"print(1)"),
                ("README.md", b"outside the context"),
            ]);
            workspace
        }
        fn request(&self) -> BuildRequest<'_> {
            BuildRequest {
                operation: self.operation,
                artifact: &self.name,
                source: &self.source,
                sources: self.sources.path(),
                inventory: &self.inventory,
                reuse: &self.reuse,
                no_cache: self.no_cache,
                scratch: self.scratch.path(),
            }
        }
        /// The key of a build of this workspace, with a fresh scratch directory.
        fn key(&mut self) -> Option<Digest> {
            self.scratch = tempfile::tempdir().unwrap();
            let mut work = FakeWork::new(podman_like(Digest::of(b"base"), Digest::of(b"i")));
            build(&podman(), &self.request(), &mut work).unwrap().key
        }
    }

    fn inventory(files: &[(&str, &[u8])]) -> SourceInventory {
        let files = files
            .iter()
            .map(|(path, content)| {
                let entry = InventoryEntry::of(FileMode::from_bits(0o644), content);
                (RelativePath::new(*path).unwrap(), entry)
            })
            .collect();
        SourceInventory::new(
            vsdeploy_domain::ProjectId::generate(),
            vsdeploy_domain::release::SourceProvenance::Directory,
            files,
            std::collections::BTreeSet::new(),
        )
        .unwrap()
    }

    /// Answers like Podman: the base image is missing, the build writes its ID.
    fn podman_like(
        base: Digest,
        built: Digest,
    ) -> impl FnMut(&NativeCommand) -> Result<Completed, RunError> {
        move |command| match command.arguments()[0].as_str() {
            "image" if command.arguments()[1] == "exists" => exited(1, ""),
            "image" if command.arguments().contains(&"json".to_owned()) => exited(0, INSPECTED),
            "image" => exited(0, &format!("sha256:{base}\n")),
            "build" => {
                let iidfile = command
                    .arguments()
                    .iter()
                    .find_map(|arg| arg.strip_prefix("--iidfile="))
                    .unwrap();
                std::fs::write(iidfile, format!("sha256:{built}")).unwrap();
                exited(0, "")
            }
            _ => exited(0, ""),
        }
    }

    #[test]
    fn a_build_pins_its_base_image_and_reports_the_built_id() {
        let workspace = Workspace::new("pinned", &format!("FROM {BASE_IMAGE}\nCOPY . /app\n"));
        let (base, built) = (Digest::of(b"base"), Digest::of(b"built"));
        let mut work = FakeWork::new(podman_like(base, built));
        let outcome = build(&podman(), &workspace.request(), &mut work).unwrap();
        assert!(!outcome.reused && outcome.key.is_some());
        let identity = outcome.identity;
        assert_eq!(identity.image_digest(), built);
        let unlabelled = r#"[{"RootFS":{"Layers":["sha256:1"]},"Config":{}}]"#;
        let expected = inspect::read(
            NativeCommand::new("podman"),
            built,
            &mut FakeWork::new(|_: &NativeCommand| exited(0, unlabelled)),
        );
        assert_eq!(
            identity.content(),
            expected.unwrap().unwrap().content,
            "the content ignores vsd's labels"
        );
        assert_eq!(work.steps().join(" "), "image pull image build image tag");
        assert_eq!(
            work.notes,
            [format!("base image {BASE_IMAGE} resolved to {base}")]
        );
        let pinned = std::fs::read_to_string(workspace.scratch.path().join("Containerfile"));
        assert_eq!(pinned.unwrap(), format!("FROM {base}\nCOPY . /app\n"));
        let command = &work.commands[3];
        for expected in [
            "--pull=never".to_owned(),
            format!("--label=io.vsdeploy.store={}", store()),
            format!("--label=io.vsdeploy.operation={}", workspace.operation),
            "--memory=512m".to_owned(),
            "--cpu-period=100000".to_owned(),
            "--cpu-quota=150000".to_owned(),
        ] {
            assert!(command.contains(&expected), "{expected} in {command:?}");
        }
        let context = workspace.sources.path().join("app");
        assert_eq!(command.last().unwrap(), context.to_str().unwrap());
        let limits: Vec<_> = work
            .described
            .iter()
            .map(NativeCommand::time_limit)
            .collect();
        let (short, long) = (vsdeploy_backend::DEFAULT_TIMEOUT, LONG_STEP);
        assert_eq!(limits, [short, long, short, long, short, short]);
        assert!(
            !command
                .iter()
                .any(|arg| arg.contains("io.vsdeploy.release"))
        );
        for described in &work.described {
            assert!(
                described
                    .environment()
                    .contains(&("XDG_RUNTIME_DIR".into(), "/run/user/1001".into())),
                "{described:?}"
            );
        }
    }

    #[test]
    fn a_present_pinned_base_is_not_pulled_and_refresh_always_pulls() {
        let recipe = format!("FROM {BASE_IMAGE}\n");
        let pinned = Workspace::new("pinned", &recipe);
        let mut answers = podman_like(Digest::of(b"b"), Digest::of(b"i"));
        let mut work = FakeWork::new(|command: &NativeCommand| {
            if command.arguments()[1] == "exists" {
                exited(0, "")
            } else {
                answers(command)
            }
        });
        build(&podman(), &pinned.request(), &mut work).unwrap();
        assert_eq!(work.steps(), ["image", "image", "build", "image", "tag"]);
        let refresh = Workspace::new("refresh", "FROM registry.example/python:3\n");
        let mut work = FakeWork::new(podman_like(Digest::of(b"b"), Digest::of(b"i")));
        build(&podman(), &refresh.request(), &mut work).unwrap();
        assert_eq!(work.steps(), ["pull", "image", "build", "image", "tag"]);
    }

    #[test]
    fn failures_say_why_and_cancellation_stays_cancellation() {
        let workspace = Workspace::new("refresh", "FROM registry.example/python:3\n");
        let mut failing = FakeWork::new(|command: &NativeCommand| {
            if command.arguments()[0] == "build" {
                let mut failed = Completed::new(Some(125), Vec::new());
                failed.log_tail = "+ false\nError: building at STEP \"RUN false\"\n".into();
                Ok(failed)
            } else {
                exited(0, &format!("sha256:{}", Digest::of(b"b")))
            }
        });
        assert_eq!(
            build(&podman(), &workspace.request(), &mut failing).unwrap_err(),
            BackendError::not_built(
                Symptom::new(workspace.name.clone(), Trouble::WasNotBuilt).output(&[
                    "+ false".to_owned(),
                    "Error: building at STEP \"RUN false\"".to_owned(),
                ]),
                "Error: building at STEP \"RUN false\"",
            )
        );
        let mut cancelled = FakeWork::new(|_: &NativeCommand| Err(RunError::Cancelled));
        assert_eq!(
            build(&podman(), &workspace.request(), &mut cancelled).unwrap_err(),
            BackendError::Cancelled
        );
        let unpinned = Workspace::new("pinned", "FROM registry.example/python:3\n");
        let mut untouched = FakeWork::new(|_: &NativeCommand| exited(0, ""));
        assert!(matches!(
            build(&podman(), &unpinned.request(), &mut untouched),
            Err(BackendError::Refused { .. })
        ));
        let left = untouched.commands;
        assert!(left.is_empty(), "{left:?}");
    }

    #[test]
    fn a_registry_image_is_pulled_once_and_labelled_by_an_empty_build() {
        let digest = "a".repeat(64);
        let reference = format!("docker.io/library/postgres@sha256:{digest}");
        let mut workspace = Workspace::new("pinned", "unused");
        workspace.source = ArtifactSource::Image(ImageReference::new(reference.as_str()).unwrap());
        let (pulled, built) = (Digest::of(b"pulled"), Digest::of(b"built"));
        let mut work = FakeWork::new(podman_like(pulled, built));
        let identity = build(&podman(), &workspace.request(), &mut work)
            .unwrap()
            .identity;
        assert_eq!(identity.image_digest(), built);
        assert_eq!(
            work.steps(),
            ["image", "pull", "image", "build", "image", "tag"]
        );
        assert_eq!(work.commands[1].last().unwrap(), &reference);
        let recipe = std::fs::read_to_string(workspace.scratch.path().join("Containerfile"));
        assert_eq!(recipe.unwrap(), format!("FROM {pulled}\n"));
        let command = &work.commands[3];
        assert!(command.contains(&format!("--label=io.vsdeploy.store={}", store())));
        assert!(!command.iter().any(|arg| arg.starts_with("--memory")));
        assert_eq!(
            command.last().unwrap(),
            workspace.scratch.path().to_str().unwrap()
        );
    }

    /// D24: the key covers the pinned recipe and the files under the context,
    /// not the build limits or files outside the context.
    #[test]
    fn the_build_key_follows_what_the_build_reads() {
        let recipe = format!("FROM {BASE_IMAGE}\nCOPY . /app\n");
        let mut workspace = Workspace::new("pinned", &recipe);
        let key = workspace.key().unwrap();
        assert_eq!(workspace.key(), Some(key), "the same inputs, the same key");
        workspace.source = source_with("pinned", "1g");
        assert_eq!(workspace.key(), Some(key), "limits are not inputs");
        workspace.inventory = inventory(&[
            ("deploy/Containerfile", recipe.as_bytes()),
            ("app/main.py", b"print(1)"),
            ("README.md", b"changed outside the context"),
        ]);
        assert_eq!(
            workspace.key(),
            Some(key),
            "files outside the context do not count"
        );
        workspace.inventory = inventory(&[
            ("deploy/Containerfile", recipe.as_bytes()),
            ("app/main.py", b"print(2)"),
        ]);
        assert_ne!(workspace.key(), Some(key), "a changed file in the context");
        let mut moved = Workspace::new("refresh", "FROM registry.example/python:3\n");
        let first = moved.key();
        let mut work = FakeWork::new(podman_like(Digest::of(b"moved base"), Digest::of(b"i")));
        moved.scratch = tempfile::tempdir().unwrap();
        let second = build(&podman(), &moved.request(), &mut work).unwrap().key;
        assert_ne!(first, second, "a moved base tag changes the key");
    }

    #[test]
    fn a_recorded_key_is_reused_without_building_or_pulling() {
        let recorded = ArtifactIdentity::new(Digest::of(b"recorded"), Digest::of(b"content"));
        let mut workspace = Workspace::new("pinned", &format!("FROM {BASE_IMAGE}\n"));
        let key = workspace.key().unwrap();
        workspace.reuse.insert(key, recorded);
        let mut work = FakeWork::new(podman_like(Digest::of(b"base"), Digest::of(b"i")));
        let outcome = build(&podman(), &workspace.request(), &mut work).unwrap();
        assert_eq!(
            outcome,
            Built {
                identity: recorded,
                key: Some(key),
                reused: true
            }
        );
        assert!(!work.steps().contains(&"build"), "{:?}", work.commands);
        assert!(work.notes.iter().any(|note| note.contains("reusing image")));
        let digest = "a".repeat(64);
        let reference = format!("docker.io/library/postgres@sha256:{digest}");
        let mut image = Workspace::new("pinned", "unused");
        image.source = ArtifactSource::Image(ImageReference::new(reference.as_str()).unwrap());
        let key = image.key().unwrap();
        image.reuse.insert(key, recorded);
        let mut work = FakeWork::new(|_: &NativeCommand| exited(0, ""));
        let outcome = build(&podman(), &image.request(), &mut work).unwrap();
        assert!(outcome.reused);
        assert!(work.commands.is_empty(), "no pull: {:?}", work.commands);
    }

    #[test]
    fn no_cache_builds_without_podmans_cache_and_a_remote_add_has_no_key() {
        let mut workspace = Workspace::new("pinned", &format!("FROM {BASE_IMAGE}\n"));
        workspace.no_cache = true;
        let mut work = FakeWork::new(podman_like(Digest::of(b"base"), Digest::of(b"i")));
        build(&podman(), &workspace.request(), &mut work).unwrap();
        let command = work.commands.iter().find(|c| c[1] == "build").unwrap();
        assert!(command.contains(&"--no-cache".to_owned()), "{command:?}");
        let slice = leftovers::build_slice(workspace.request().operation);
        assert!(command.contains(&format!("--cgroup-parent={slice}")));
        let remote = format!("FROM {BASE_IMAGE}\nADD https://example.org/app.tar.gz /app\n");
        let mut fetching = Workspace::new("pinned", &remote);
        assert_eq!(fetching.key(), None);
    }

    /// One line of the Store's image list.
    fn listed(id: Digest, operation: &str) -> String {
        format!("sha256:{id} {operation}\n")
    }

    #[test]
    fn the_list_names_the_store_images_with_their_operations() {
        let operation = OperationId::generate();
        let (mine, odd) = (Digest::of(b"mine"), Digest::of(b"odd"));
        // An image with two names is listed twice.
        let line = listed(mine, &operation.to_string());
        let answer = format!("{line}{}{line}", listed(odd, ""));
        let mut work = FakeWork::new(|_: &NativeCommand| exited(0, &answer));
        let images = list(&podman(), &mut work).unwrap();
        assert_eq!(
            images,
            [StoredImage {
                image: mine,
                operation
            }]
        );
        assert_eq!(work.commands.len(), 1, "one list answers for every image");
        assert!(
            work.commands[0].contains(&format!("--filter=label=io.vsdeploy.store={}", store()))
        );
        assert_eq!(work.notes.len(), 1, "{:?}", work.notes);
        let mut broken = FakeWork::new(|_: &NativeCommand| exited(125, ""));
        assert_eq!(
            list(&podman(), &mut broken),
            Err(BackendError::failed("image listing")),
            "a list that failed is not an empty one"
        );
    }

    /// `podman image prune` leaves an image that has a name.
    #[test]
    fn a_built_image_gets_a_name() {
        let workspace = Workspace::new("pinned", &format!("FROM {BASE_IMAGE}\n"));
        let built = Digest::of(b"built");
        let mut work = FakeWork::new(podman_like(Digest::of(b"base"), built));
        build(&podman(), &workspace.request(), &mut work).unwrap();
        let name = format!("localhost/vsdeploy/{}:{built}", store());
        let last = work.commands.last().unwrap();
        assert_eq!(*last, ["podman", "tag", &built.to_string(), &name]);
    }

    /// Images of an earlier version have no name; one that cannot get it is
    /// noted and stops nothing.
    #[test]
    fn only_images_without_a_name_are_given_one() {
        let (old, named) = (Digest::of(b"old"), Digest::of(b"named"));
        let listed = format!(
            "<none>:<none>\n{}\ndocker.io/library/x:1\n",
            podman().name_of(named)
        );
        let mut work = FakeWork::new(|command: &NativeCommand| {
            if command.arguments()[0] == "tag" {
                exited(125, "")
            } else {
                exited(0, &listed)
            }
        });
        protect(&podman(), &[old, named], &mut work).unwrap();
        let tagged: Vec<_> = work.commands.iter().filter(|c| c[1] == "tag").collect();
        assert_eq!(tagged.len(), 1, "{tagged:?}");
        assert_eq!(tagged[0][2], old.to_string());
        assert_eq!(work.notes.len(), 1, "{:?}", work.notes);
        let mut nothing = FakeWork::new(|_: &NativeCommand| exited(125, ""));
        protect(&podman(), &[], &mut nothing).unwrap();
        assert_eq!(nothing.commands, Vec::<Vec<String>>::new());
    }

    #[test]
    fn removal_checks_the_store_label_of_each_image() {
        let (mine, other) = (Digest::of(b"mine"), Digest::of(b"other"));
        let mut work = FakeWork::new(|command: &NativeCommand| {
            exited(
                0,
                &match command.arguments()[1].as_str() {
                    "ls" => listed(mine, "x"),
                    _ => String::new(),
                },
            )
        });
        remove(&podman(), &[mine, other], &mut work).unwrap();
        let removed: Vec<_> = work.commands.iter().filter(|c| c[2] == "rm").collect();
        assert_eq!(removed, [&vec!["podman", "image", "rm", &mine.to_string()]]);
        assert!(
            work.notes
                .iter()
                .any(|note| note.contains("not this Store's")),
            "{:?}",
            work.notes
        );
        let mut broken = FakeWork::new(|_: &NativeCommand| exited(125, ""));
        assert!(remove(&podman(), &[mine], &mut broken).is_err());
    }

    /// `podman image inspect` fails alike for a missing image and a broken
    /// Podman; only a list that succeeds says the image is missing.
    #[test]
    fn an_image_is_missing_only_when_the_list_says_so() {
        let id = Digest::of(b"image");
        let read = |code: i32, list: String| {
            let mut work = FakeWork::new(move |command: &NativeCommand| {
                match command.arguments()[1].as_str() {
                    "ls" => exited(code, &list),
                    _ => exited(125, ""),
                }
            });
            inspect::read(NativeCommand::new("podman"), id, &mut work)
        };
        assert_eq!(read(0, String::new()), Ok(None));
        assert!(read(0, format!("sha256:{id}\n")).is_err());
        assert!(read(125, String::new()).is_err());
    }

    /// `podman image rm` exits 2 when it removed the image but a build-cache
    /// parent is still used by a container a killed build left behind, and
    /// fails while a container uses the image itself.
    #[test]
    fn removal_is_decided_by_the_image_not_by_cache_parents() {
        let mine = Digest::of(b"mine");
        let removal = |remains: bool| {
            let mut work = FakeWork::new(move |command: &NativeCommand| {
                match command.arguments()[1].as_str() {
                    "ls" => exited(0, &listed(mine, "x")),
                    "rm" => exited(2, ""),
                    "exists" => exited(i32::from(!remains), ""),
                    other => panic!("unexpected podman image {other}"),
                }
            });
            let result = remove(&podman(), &[mine], &mut work);
            (result, work.notes)
        };
        let (removed, notes) = removal(false);
        assert_eq!(removed, Ok(()));
        assert!(notes[0].contains("build-cache parents"), "{notes:?}");
        let (kept, notes) = removal(true);
        assert_eq!(kept, Ok(()), "an image in use stays for a later removal");
        assert!(notes[0].contains("still in use"), "{notes:?}");
    }
}
