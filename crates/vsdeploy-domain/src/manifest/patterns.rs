//! Source patterns: identical semantics for directory and Git snapshots.
//!
//! A literal selects one file; `*` and `?` match within one path component; a
//! standalone `**` spans zero or more directories. Exclusion wins.
use crate::value::{RelativePath, ValueError};

/// One validated `[sources]` pattern.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourcePattern {
    text: String,
    parts: Vec<Part>,
}

/// One component of a pattern.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Part {
    /// `**`: zero or more directories.
    Any,
    Literal(String),
    /// Has a `*` or `?`.
    Glob(Vec<char>),
}
impl Part {
    fn new(text: &str) -> Self {
        if text == "**" {
            Self::Any
        } else if text.contains(['*', '?']) {
            Self::Glob(text.chars().collect())
        } else {
            Self::Literal(text.to_owned())
        }
    }
}
impl SourcePattern {
    pub fn new(value: &str) -> Result<Self, ValueError> {
        let invalid = |rule| ValueError::new("source pattern", rule);
        RelativePath::new(value).map_err(|_| invalid("expected a canonical relative pattern"))?;
        if value.len() > 1024 || value.split('/').count() > 128 {
            return Err(invalid("pattern is too long"));
        }
        if value.contains(['[', ']', '{', '}', '!'])
            || value
                .split('/')
                .any(|part| part.contains("**") && part != "**")
        {
            return Err(invalid(
                "only literals, '*', '?' and a standalone '**' are supported",
            ));
        }
        Ok(Self {
            text: value.to_owned(),
            parts: value.split('/').map(Part::new).collect(),
        })
    }
    pub fn as_str(&self) -> &str {
        &self.text
    }
    /// Whether it names one path, without `*` or `?`.
    fn is_literal(&self) -> bool {
        let literal = |part: &Part| matches!(part, Part::Literal(_));
        self.parts.iter().all(literal)
    }
    /// Whether `path` is selected by this pattern.
    pub fn matches(&self, path: &str) -> bool {
        match_parts(path, &self.parts, false)
    }
    /// Whether some path below the directory `prefix` can match this pattern.
    pub fn may_match_below(&self, prefix: &str) -> bool {
        match_parts(prefix, &self.parts, true)
    }
}

/// The validated `[sources]` section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourcePatterns {
    include: Vec<SourcePattern>,
    exclude: Vec<SourcePattern>,
    /// Paths the capture policy would refuse by their name alone, which the
    /// Project publishes on purpose. They select nothing.
    allow: Vec<SourcePattern>,
}
impl SourcePatterns {
    pub(crate) fn new(
        include: Vec<SourcePattern>,
        exclude: Vec<SourcePattern>,
        allow: Vec<SourcePattern>,
    ) -> Self {
        Self {
            include,
            exclude,
            allow,
        }
    }
    pub fn allow(&self) -> &[SourcePattern] {
        &self.allow
    }
    /// Whether the Project allows `path` although its name is one the
    /// capture policy refuses; its content is still checked.
    pub fn allows(&self, path: &str) -> bool {
        self.allow.iter().any(|p| p.matches(path))
    }
    pub fn include(&self) -> &[SourcePattern] {
        &self.include
    }
    pub fn exclude(&self) -> &[SourcePattern] {
        &self.exclude
    }
    pub fn excludes(&self, path: &str) -> bool {
        self.exclude.iter().any(|p| p.matches(path))
    }
    /// Whether the file `path` is a selected source member.
    pub fn selects(&self, path: &str) -> bool {
        self.include.iter().any(|p| p.matches(path))
            && !self.excludes(path)
            && !of_installations(path)
    }
    /// Whether nothing says what to do with the file `path`: no pattern
    /// selects it and none excludes it.
    pub fn passes_over(&self, path: &str) -> bool {
        !self.selects(path) && !self.excludes(path) && !of_installations(path)
    }
    /// The patterns that name one path and could only select a file there:
    /// a directory at such a path is a mistake (`web` for `web/**`), while a
    /// `*` that also matches a directory just passes it.
    pub fn files_named(&self) -> impl Iterator<Item = &str> {
        self.include
            .iter()
            .filter(|p| p.is_literal())
            .map(SourcePattern::as_str)
            .filter(|path| !self.excludes(path) && !self.descends_into(path))
    }
    /// Whether capture must look inside the directory `path`.
    pub fn descends_into(&self, path: &str) -> bool {
        self.include.iter().any(|p| p.may_match_below(path))
            && !of_installations(path)
            && !self
                .exclude
                .iter()
                .any(|p| p.as_str().ends_with("/**") && p.matches(path))
    }
}

/// Where the settings files of the Installations are in a Project.
pub const INSTALLATIONS_PATH: &str = "deploy/installations";

/// The settings of an Installation are not the application's: their files
/// never belong to a Release, whatever the patterns say.
fn of_installations(path: &str) -> bool {
    path.strip_prefix(INSTALLATIONS_PATH)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

fn component(path: &str, pattern: &[char]) -> bool {
    let path: Vec<char> = path.chars().collect();
    let mut reachable = vec![false; path.len() + 1];
    reachable[0] = true;
    for &character in pattern {
        let mut next = vec![false; path.len() + 1];
        for i in 0..=path.len() {
            if character == '*' {
                next[i] = reachable[i] || i > 0 && next[i - 1];
            } else if i > 0 {
                next[i] = reachable[i - 1] && (character == '?' || character == path[i - 1]);
            }
        }
        reachable = next;
    }
    reachable[path.len()]
}

fn match_parts(path: &str, pattern: &[Part], descendant: bool) -> bool {
    let path: Vec<&str> = path.split('/').collect();
    let mut table = vec![vec![false; pattern.len() + 1]; path.len() + 1];
    table[path.len()][pattern.len()] = !descendant;
    for j in (0..pattern.len()).rev() {
        table[path.len()][j] = descendant || pattern[j] == Part::Any && table[path.len()][j + 1];
    }
    for i in (0..path.len()).rev() {
        for j in (0..pattern.len()).rev() {
            table[i][j] = match &pattern[j] {
                Part::Any => table[i][j + 1] || table[i + 1][j],
                Part::Literal(name) => name == path[i] && table[i + 1][j + 1],
                Part::Glob(glob) => table[i + 1][j + 1] && component(path[i], glob),
            };
        }
    }
    table[0][0]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(serde::Deserialize)]
    struct Case {
        path: String,
        pattern: String,
        matches: bool,
    }

    #[test]
    fn shared_source_pattern_cases() {
        let cases: Vec<Case> =
            serde_json::from_str(include_str!("../../../../fixtures/source-patterns.json"))
                .unwrap();
        assert!(!cases.is_empty());
        for case in cases {
            let pattern = SourcePattern::new(&case.pattern).unwrap();
            assert_eq!(
                pattern.matches(&case.path),
                case.matches,
                "{} {}",
                case.path,
                case.pattern
            );
        }
    }

    #[test]
    fn unsupported_syntax_is_refused() {
        for value in [
            "a/**b",
            "a/../b",
            "a/[x]",
            "!x",
            "a//b",
            "/a",
            "a/{b,c}",
            &"é".repeat(513),
        ] {
            assert!(SourcePattern::new(value).is_err(), "{value}");
        }
    }

    #[test]
    fn the_settings_of_installations_are_never_sources() {
        let all = SourcePatterns::new(
            vec![SourcePattern::new("**").unwrap()],
            Vec::new(),
            Vec::new(),
        );
        assert!(!all.selects("deploy/installations/production.toml"));
        assert!(!all.descends_into("deploy/installations"));
        assert!(all.selects("deploy/installations.md") && all.descends_into("deploy"));
    }

    #[test]
    fn exclusion_wins_and_subtree_exclusion_stops_descent() {
        let pattern = |value| SourcePattern::new(value).unwrap();
        let patterns = SourcePatterns::new(
            vec![pattern("**")],
            vec![pattern(".*"), pattern("cache/**")],
            vec![pattern("profiles/**")],
        );
        assert!(!patterns.selects(".hidden"));
        assert!(patterns.selects("app.py"));
        assert!(!patterns.descends_into("cache"));
        assert!(patterns.descends_into("src"));
        let named = SourcePatterns::new(
            vec![
                pattern("web"),
                pattern("app"),
                pattern("app/**"),
                pattern("*.py"),
            ],
            vec![],
            vec![],
        );
        assert_eq!(named.files_named().collect::<Vec<_>>(), ["web"]);
        // An allowed path is still selected only by `include`.
        assert!(patterns.allows("profiles/app.toml"));
        assert!(!patterns.allows("app.py"));
    }
}
