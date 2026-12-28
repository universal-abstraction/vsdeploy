//! Color on a terminal: only words that say something is wrong have one, and
//! every text reads the same without it.

/// What failed or does not run.
pub(crate) fn failure(text: &str, color: bool) -> String {
    painted("1;31", text, color)
}

/// What a person should look at.
pub(crate) fn warning(text: &str, color: bool) -> String {
    painted("1;33", text, color)
}

fn painted(code: &str, text: &str, color: bool) -> String {
    if color && !text.is_empty() {
        format!("\x1b[{code}m{text}\x1b[0m")
    } else {
        text.to_owned()
    }
}
