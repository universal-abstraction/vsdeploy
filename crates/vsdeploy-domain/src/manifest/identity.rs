//! `deploy/.project-id`: one UUID in the hyphenated form followed by one LF.
use crate::id::{ProjectId, UUID_TEXT_LEN};

/// Exact size of the identity file in bytes.
pub const IDENTITY_FILE_LEN: usize = UUID_TEXT_LEN + 1;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("Project identity must be a lowercase hyphenated UUID followed by LF")]
pub struct InvalidIdentityFile;

pub fn parse_identity_file(data: &[u8]) -> Result<ProjectId, InvalidIdentityFile> {
    let text = data
        .strip_suffix(b"\n")
        .filter(|_| data.len() == IDENTITY_FILE_LEN)
        .and_then(|text| std::str::from_utf8(text).ok())
        .ok_or(InvalidIdentityFile)?;
    text.parse().map_err(|_| InvalidIdentityFile)
}

pub fn identity_file(id: ProjectId) -> String {
    format!("{id}\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_file_round_trips_and_is_strict() {
        let id = ProjectId::generate();
        let text = identity_file(id);
        assert_eq!(text.len(), IDENTITY_FILE_LEN);
        assert_eq!(parse_identity_file(text.as_bytes()).unwrap(), id);
        let simple = format!("{}\n", id.as_uuid().simple());
        for invalid in [
            simple.as_str(),
            text.trim_end(),
            &format!("{id}\r\n"),
            &format!("{id}\n\n"),
            &text.to_uppercase(),
            "",
        ] {
            assert!(
                parse_identity_file(invalid.as_bytes()).is_err(),
                "{invalid:?}"
            );
        }
    }
}
