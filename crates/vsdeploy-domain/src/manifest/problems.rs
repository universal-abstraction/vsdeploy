//! What is wrong with a manifest: every problem the parser finds, each with
//! the place in the file where a person corrects it.
use super::{MANIFEST_PATH, ManifestError};
use crate::value::ValueError;
use std::ops::Range;

/// One problem of a manifest, shown as "deploy/project.toml:12:5:
/// services.web.limits: missing field `memory`; add memory = "256m"".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManifestProblem {
    /// Line and column, each from 1.
    place: Option<(usize, usize)>,
    error: ManifestError,
}
impl ManifestProblem {
    pub fn error(&self) -> &ManifestError {
        &self.error
    }
    pub fn into_error(self) -> ManifestError {
        self.error
    }
}
impl std::fmt::Display for ManifestProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (&self.error, self.place) {
            // It names its place itself.
            (ManifestError::Syntax(located), _) => f.write_str(located),
            (error, Some((line, column))) => write!(f, "{MANIFEST_PATH}:{line}:{column}: {error}"),
            (error, None) => write!(f, "{MANIFEST_PATH}: {error}"),
        }
    }
}

/// `errors` of the manifest `text`, in the order of their places.
pub(super) fn placed(text: &str, errors: Vec<ManifestError>) -> Vec<ManifestProblem> {
    let mut problems = Problems::new(text);
    for error in errors {
        problems.push(error);
    }
    problems.found()
}

/// Collects the problems of one manifest while it is read.
pub(super) struct Problems<'a> {
    text: &'a str,
    /// Each with its byte offset, when the error itself gave one.
    errors: Vec<(Option<usize>, ManifestError)>,
}
impl<'a> Problems<'a> {
    pub(super) fn new(text: &'a str) -> Self {
        Self {
            text,
            errors: Vec::new(),
        }
    }
    pub(super) fn is_empty(&self) -> bool {
        self.errors.is_empty()
    }
    pub(super) fn push(&mut self, error: ManifestError) {
        self.errors.push((None, error));
    }
    pub(super) fn invalid(&mut self, field: impl Into<String>, reason: impl std::fmt::Display) {
        self.push(super::invalid(field, reason));
    }
    /// The value, or `None` with its error kept.
    pub(super) fn keep<T>(&mut self, result: Result<T, ManifestError>) -> Option<T> {
        result.map_err(|error| self.push(error)).ok()
    }
    /// [`Self::keep`] for a value of `field`.
    pub(super) fn value<T>(
        &mut self,
        field: impl Into<String>,
        result: Result<T, ValueError>,
    ) -> Option<T> {
        self.keep(super::value(field, result))
    }
    pub(super) fn missing(&mut self, table: &str, field: &'static str, example: &'static str) {
        self.push(ManifestError::Missing {
            table: table.to_owned(),
            field,
            example,
        });
    }
    /// The value of a field that must be there; `example` is what to write.
    pub(super) fn required<T>(
        &mut self,
        table: &str,
        field: &'static str,
        value: Option<T>,
        example: &'static str,
    ) -> Option<T> {
        if value.is_none() {
            self.missing(table, field, example);
        }
        value
    }
    /// A section the schema does not have, by the place of its name.
    pub(super) fn unknown_section(&mut self, offset: usize) {
        let error = located_at(self.text, offset, "unknown section");
        self.errors
            .push((Some(offset), ManifestError::Syntax(error)));
    }
    /// A TOML error: a syntax error, or a value of the wrong type.
    pub(super) fn syntax(&mut self, error: &toml::de::Error) {
        let offset = error.span().map(|span| span.start.min(self.text.len()));
        let error = ManifestError::Syntax(located(self.text, error));
        self.errors.push((offset, error));
    }
    /// Every problem, in the order of their places; those of the whole
    /// file last.
    pub(super) fn found(self) -> Vec<ManifestProblem> {
        if self.errors.is_empty() {
            return Vec::new();
        }
        let nodes = nodes(self.text);
        let mut found: Vec<(Option<usize>, ManifestError)> = self
            .errors
            .into_iter()
            .map(|(offset, error)| {
                let offset = offset.or_else(|| offset_of(&nodes, error.field()?));
                (offset, error)
            })
            .collect();
        found.sort_by_key(|(offset, _)| offset.unwrap_or(usize::MAX));
        found
            .into_iter()
            .map(|(offset, error)| ManifestProblem {
                place: offset.map(|offset| place(self.text, offset)),
                error,
            })
            .collect()
    }
}

/// A TOML error of the manifest where a person finds it, with the field it
/// is about: "deploy/project.toml:12:5: services.web.limits.memory: invalid
/// type: integer `512`, expected a string".
pub(super) fn located(text: &str, error: &toml::de::Error) -> String {
    let message = plain(error.message());
    match error.span() {
        Some(span) => located_at(text, span.start.min(text.len()), &message),
        None => format!("{MANIFEST_PATH}: {message}"),
    }
}

fn located_at(text: &str, offset: usize, message: &str) -> String {
    let (line, column) = place(text, offset);
    match field_at(text, offset) {
        // How Compose writes it.
        Some(field)
            if message.contains("type: sequence")
                && field
                    .strip_prefix("services.")
                    .and_then(|rest| rest.strip_suffix(".ports"))
                    .is_some_and(|service| !service.contains('.')) =>
        {
            format!(
                "{MANIFEST_PATH}:{line}:{column}: {field}: name each port the service listens on: \
             ports = {{ http = 8000 }}; the port on the host is chosen \
             for each Installation"
            )
        }
        Some(field) => format!("{MANIFEST_PATH}:{line}:{column}: {field}: {message}"),
        None => format!("{MANIFEST_PATH}:{line}:{column}: {message}"),
    }
}

/// The line and column, from 1, of a byte offset.
fn place(text: &str, offset: usize) -> (usize, usize) {
    let before = &text[..offset];
    let line = before.matches('\n').count() + 1;
    let column = before.len() - before.rfind('\n').map_or(0, |newline| newline + 1) + 1;
    (line, column)
}

/// A key or array item of the document, named as the errors name fields:
/// `services.web.limits.memory`, `checks[0].command`.
struct Node {
    field: String,
    key: Range<usize>,
    value: Range<usize>,
}

/// Every node of the manifest, a table before what it holds; none for text
/// TOML cannot parse.
fn nodes(text: &str) -> Vec<Node> {
    fn visit(
        field: &str,
        key: Range<usize>,
        value: &toml::Spanned<toml::de::DeValue<'_>>,
        nodes: &mut Vec<Node>,
    ) {
        nodes.push(Node {
            field: field.to_owned(),
            key,
            value: value.span(),
        });
        match value.get_ref() {
            toml::de::DeValue::Table(table) => {
                for (key, value) in table {
                    let field = format!("{field}.{}", key.get_ref());
                    visit(&field, key.span(), value, nodes);
                }
            }
            toml::de::DeValue::Array(items) => {
                for (index, item) in items.iter().enumerate() {
                    visit(&format!("{field}[{index}]"), item.span(), item, nodes);
                }
            }
            toml::de::DeValue::String(_)
            | toml::de::DeValue::Integer(_)
            | toml::de::DeValue::Float(_)
            | toml::de::DeValue::Boolean(_)
            | toml::de::DeValue::Datetime(_) => {}
        }
    }
    let mut nodes = Vec::new();
    if let Ok(document) = toml::de::DeTable::parse(text) {
        for (key, value) in document.get_ref() {
            visit(key.get_ref(), key.span(), value, &mut nodes);
        }
    }
    nodes
}

/// The field at byte `offset`: the deepest one whose name or value covers it.
fn field_at(text: &str, offset: usize) -> Option<String> {
    nodes(text)
        .into_iter()
        .filter(|node| node.key.contains(&offset) || node.value.contains(&offset))
        .max_by_key(|node| node.field.matches(['.', '[']).count())
        .map(|node| node.field)
}

/// Where `field` is, or the nearest table around it that the file has.
fn offset_of(nodes: &[Node], field: &str) -> Option<usize> {
    nodes
        .iter()
        .filter(|node| {
            field
                .strip_prefix(node.field.as_str())
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '[']))
        })
        .max_by_key(|node| node.field.len())
        .map(|node| node.key.start)
}

/// Serde's names of Rust types in a message, in the words of TOML.
fn plain(message: &str) -> String {
    [
        ("expected f64", "expected a number"),
        ("expected f32", "expected a number"),
        ("expected u64", "expected a whole number"),
        ("expected u32", "expected a whole number"),
        ("expected u16", "expected a whole number"),
        ("expected u8", "expected a whole number"),
        ("expected i64", "expected a whole number"),
        ("expected usize", "expected a whole number"),
        ("expected a sequence", "expected an array"),
        ("expected a map", "expected a table"),
    ]
    .iter()
    .fold(message.to_owned(), |text, (rust, words)| {
        text.replace(rust, words)
    })
}
