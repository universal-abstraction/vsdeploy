//! The `vsd-server` that `vsd server install|upgrade` uploads, and its check
//! before anything leaves this machine. `install.sh` puts it out of `PATH`,
//! in `PREFIX/libexec/vsdeploy/`, with the SHA-256 it installed in
//! `vsd-server.sha256` beside it: the client carries the server binary for
//! the server and never runs it. A build tree or an archive keeps it next to
//! `vsd`, without a checksum file.
use crate::error::Result;
use std::path::{Path, PathBuf};
use vsdeploy_domain::Digest;
use vsdeploy_workspace::WorkspaceError;

/// Where `install.sh` puts the server binary, relative to `PREFIX` (the
/// parent of the directory of `vsd`).
pub const INSTALLED: &str = "libexec/vsdeploy/vsd-server";

/// Why the server binary was refused before the upload.
#[derive(Debug, thiserror::Error)]
pub enum ServerBinaryError {
    #[error(
        "vsd-server is not installed with this vsd (looked for {} and {}); run install.sh again, or name one with --server-binary",
        .looked[0].display(),
        .looked[1].display()
    )]
    NotFound { looked: [PathBuf; 2] },
    #[error(
        "cannot check {} before the upload: {} is missing; run install.sh again",
        .binary.display(),
        .checksum.display()
    )]
    ChecksumMissing { binary: PathBuf, checksum: PathBuf },
    #[error(
        "{} holds no SHA-256 of vsd-server (expected one line `HEX  vsd-server`); run install.sh again",
        .checksum.display()
    )]
    ChecksumInvalid { checksum: PathBuf },
    #[error(
        "{} is damaged or was replaced: its SHA-256 is {actual}, {} records {expected}; nothing was uploaded, run install.sh again",
        .binary.display(),
        .checksum.display()
    )]
    Damaged {
        binary: PathBuf,
        checksum: PathBuf,
        actual: Digest,
        expected: Digest,
    },
}

/// A `vsd-server` file and whether a checksum file must vouch for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerBinary {
    pub path: PathBuf,
    /// Installed by `install.sh`, which always writes the checksum file: a
    /// missing one is refused. Elsewhere one is checked when present.
    pub checksum_required: bool,
}

impl ServerBinary {
    /// A file the person named (`--server-binary`).
    pub fn named(path: PathBuf) -> Self {
        Self {
            path,
            checksum_required: false,
        }
    }

    /// The server binary of the `vsd` in `directory`: installed in
    /// `PREFIX/libexec/vsdeploy/`, else next to it (a build tree, an archive).
    pub fn beside(directory: &Path) -> Result<Self> {
        let prefix = directory.parent().unwrap_or(directory);
        let installed = prefix.join(INSTALLED);
        if installed.is_file() {
            return Ok(Self {
                path: installed,
                checksum_required: true,
            });
        }
        let next = directory.join("vsd-server");
        if next.is_file() {
            return Ok(Self::named(next));
        }
        Err(ServerBinaryError::NotFound {
            looked: [installed, next],
        }
        .into())
    }

    /// `FILE.sha256`, in the format of `sha256sum`.
    pub fn checksum_path(&self) -> PathBuf {
        let mut name = self.path.clone().into_os_string();
        name.push(".sha256");
        name.into()
    }

    /// Read the binary and check it against its checksum file; the bytes and
    /// their SHA-256 when it is in order.
    pub async fn read(&self) -> Result<(Vec<u8>, Digest)> {
        let bytes =
            tokio::fs::read(&self.path)
                .await
                .map_err(|source| WorkspaceError::LocalIo {
                    operation: "read",
                    path: self.path.clone(),
                    source,
                })?;
        let actual = Digest::of(&bytes);
        let checksum = self.checksum_path();
        let text = match tokio::fs::read_to_string(&checksum).await {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if self.checksum_required {
                    return Err(ServerBinaryError::ChecksumMissing {
                        binary: self.path.clone(),
                        checksum,
                    }
                    .into());
                }
                return Ok((bytes, actual));
            }
            Err(source) => {
                return Err(WorkspaceError::LocalIo {
                    operation: "read",
                    path: checksum,
                    source,
                }
                .into());
            }
        };
        let expected = recorded(&text).ok_or_else(|| ServerBinaryError::ChecksumInvalid {
            checksum: checksum.clone(),
        })?;
        if actual != expected {
            return Err(ServerBinaryError::Damaged {
                binary: self.path.clone(),
                checksum,
                actual,
                expected,
            }
            .into());
        }
        Ok((bytes, actual))
    }
}

/// The digest of a `sha256sum` line: `HEX  NAME` or `HEX *NAME`, one line.
fn recorded(text: &str) -> Option<Digest> {
    let mut lines = text.lines().filter(|line| !line.trim().is_empty());
    let line = lines.next()?;
    if lines.next().is_some() {
        return None;
    }
    let (hex, name) = line.split_once(' ')?;
    let name = name.strip_prefix(' ').or_else(|| name.strip_prefix('*'))?;
    if name.is_empty() {
        return None;
    }
    hex.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::SetupError;

    const SERVER: &[u8] = b"a vsd-server";

    fn line(bytes: &[u8]) -> String {
        format!("{}  vsd-server\n", Digest::of(bytes))
    }

    /// `PREFIX/bin` and `PREFIX/libexec/vsdeploy` as install.sh lays them out.
    fn installed(checksum: Option<&str>) -> (tempfile::TempDir, PathBuf) {
        let prefix = tempfile::tempdir().unwrap();
        let bin = prefix.path().join("bin");
        let libexec = prefix.path().join("libexec/vsdeploy");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&libexec).unwrap();
        std::fs::write(libexec.join("vsd-server"), SERVER).unwrap();
        if let Some(text) = checksum {
            std::fs::write(libexec.join("vsd-server.sha256"), text).unwrap();
        }
        (prefix, bin)
    }

    fn refusal(error: SetupError) -> ServerBinaryError {
        let SetupError::Binary(refusal) = error else {
            panic!("not a server binary refusal: {error}");
        };
        *refusal
    }

    #[tokio::test]
    async fn the_installed_binary_is_read_when_its_checksum_matches() {
        let (_prefix, bin) = installed(Some(&line(SERVER)));
        let server = ServerBinary::beside(&bin).unwrap();
        assert!(server.checksum_required);
        assert!(server.path.ends_with("libexec/vsdeploy/vsd-server"));
        let (bytes, digest) = server.read().await.unwrap();
        assert_eq!(bytes, SERVER);
        assert_eq!(digest, Digest::of(SERVER));
    }

    #[tokio::test]
    async fn the_installed_binary_wins_over_one_left_in_bin() {
        let (_prefix, bin) = installed(Some(&line(SERVER)));
        std::fs::write(bin.join("vsd-server"), b"an older vsd-server").unwrap();
        let server = ServerBinary::beside(&bin).unwrap();
        assert!(server.path.ends_with("libexec/vsdeploy/vsd-server"));
    }

    #[tokio::test]
    async fn a_changed_binary_is_refused_with_both_digests() {
        let (_prefix, bin) = installed(Some(&line(b"another vsd-server")));
        let server = ServerBinary::beside(&bin).unwrap();
        let error = server.read().await.unwrap_err();
        let text = error.to_string();
        assert!(
            matches!(refusal(error), ServerBinaryError::Damaged { .. }),
            "{text}"
        );
        assert!(text.contains("is damaged or was replaced"), "{text}");
        assert!(text.contains(&Digest::of(SERVER).to_string()), "{text}");
        assert!(
            text.contains(&Digest::of(b"another vsd-server").to_string()),
            "{text}"
        );
        assert!(
            text.ends_with("nothing was uploaded, run install.sh again"),
            "{text}"
        );
    }

    #[tokio::test]
    async fn an_installed_binary_without_its_checksum_is_refused() {
        let (_prefix, bin) = installed(None);
        let error = ServerBinary::beside(&bin)
            .unwrap()
            .read()
            .await
            .unwrap_err();
        let text = error.to_string();
        assert!(
            matches!(refusal(error), ServerBinaryError::ChecksumMissing { .. }),
            "{text}"
        );
        assert!(text.contains("vsd-server.sha256 is missing"), "{text}");
    }

    #[tokio::test]
    async fn a_checksum_file_that_holds_no_digest_is_refused() {
        for text in [
            "",
            "not a digest\n",
            "abc  vsd-server\n",
            &format!("{}\n", Digest::of(SERVER)),
            &format!("{}{}", line(SERVER), line(SERVER)),
        ] {
            let (_prefix, bin) = installed(Some(text));
            let error = ServerBinary::beside(&bin)
                .unwrap()
                .read()
                .await
                .unwrap_err();
            assert!(
                matches!(refusal(error), ServerBinaryError::ChecksumInvalid { .. }),
                "{text:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_build_tree_binary_needs_no_checksum_and_is_checked_by_one() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("release");
        std::fs::create_dir(&directory).unwrap();
        std::fs::write(directory.join("vsd-server"), SERVER).unwrap();
        let server = ServerBinary::beside(&directory).unwrap();
        assert!(!server.checksum_required);
        server.read().await.unwrap();
        std::fs::write(server.checksum_path(), line(b"other")).unwrap();
        let error = server.read().await.unwrap_err();
        assert!(matches!(refusal(error), ServerBinaryError::Damaged { .. }));
    }

    #[test]
    fn a_missing_binary_names_both_places_and_the_way_out() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("bin");
        std::fs::create_dir(&directory).unwrap();
        let error = ServerBinary::beside(&directory).unwrap_err();
        let text = error.to_string();
        assert!(
            text.starts_with("vsd-server is not installed with this vsd (looked for "),
            "{text}"
        );
        assert!(text.contains("libexec/vsdeploy/vsd-server and "), "{text}");
        assert!(
            text.ends_with("; run install.sh again, or name one with --server-binary"),
            "{text}"
        );
    }

    #[test]
    fn a_checksum_line_is_read_as_sha256sum_writes_it() {
        let digest = Digest::of(SERVER);
        assert_eq!(recorded(&format!("{digest}  vsd-server\n")), Some(digest));
        assert_eq!(recorded(&format!("{digest} *vsd-server")), Some(digest));
        assert_eq!(recorded(&format!("{digest} vsd-server")), None);
        assert_eq!(recorded(&format!("{digest}  ")), None);
    }

    #[test]
    fn the_checksum_file_sits_beside_the_binary() {
        let server = ServerBinary::named("/opt/vsd/vsd-server-0.8.0".into());
        assert_eq!(
            server.checksum_path(),
            Path::new("/opt/vsd/vsd-server-0.8.0.sha256")
        );
    }
}
