//! Source patterns: identical semantics for directory and Git snapshots.
//!
//! A literal selects one file; `*` and `?` match within one path component; a
//! standalone `**` spans zero or more directories. Exclusion wins.
use crate::value::{RelativePath, ValueError};

/// One validated `[sources]` pattern.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourcePattern(String);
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
        Ok(Self(value.to_owned()))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
    /// Whether `path` is selected by this pattern.
    pub fn matches(&self, path: &str) -> bool {
        match_parts(path, &self.0, false)
    }
    /// Whether some path below the directory `prefix` can match this pattern.
    pub fn may_match_below(&self, prefix: &str) -> bool {
        match_parts(prefix, &self.0, true)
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
    /// Whether the file `path` is a selected source member.
    pub fn selects(&self, path: &str) -> bool {
        self.include.iter().any(|p| p.matches(path))
            && !self.exclude.iter().any(|p| p.matches(path))
    }
    /// Whether capture must look inside the directory `path`.
    pub fn descends_into(&self, path: &str) -> bool {
        self.include.iter().any(|p| p.may_match_below(path))
            && !self
                .exclude
                .iter()
                .any(|p| p.as_str().ends_with("/**") && p.matches(path))
    }
}

fn component(path: &str, pattern: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let path: Vec<char> = path.chars().collect();
    let mut reachable = vec![false; path.len() + 1];
    reachable[0] = true;
    for character in pattern {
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

fn match_parts(path: &str, pattern: &str, descendant: bool) -> bool {
    let path: Vec<&str> = path.split('/').collect();
    let pattern: Vec<&str> = pattern.split('/').collect();
    let mut table = vec![vec![false; pattern.len() + 1]; path.len() + 1];
    table[path.len()][pattern.len()] = !descendant;
    for j in (0..pattern.len()).rev() {
        table[path.len()][j] = descendant || pattern[j] == "**" && table[path.len()][j + 1];
    }
    for i in (0..path.len()).rev() {
        for j in (0..pattern.len()).rev() {
            table[i][j] = if pattern[j] == "**" {
                table[i][j + 1] || table[i + 1][j]
            } else {
                component(path[i], pattern[j]) && table[i + 1][j + 1]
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
        // An allowed path is still selected only by `include`.
        assert!(patterns.allows("profiles/app.toml"));
        assert!(!patterns.allows("app.py"));
    }
}
