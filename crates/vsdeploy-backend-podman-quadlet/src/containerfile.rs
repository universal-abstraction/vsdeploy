//! Containerfile rules of a Release build (docs/server.md, B3): literal base
//! images, pinned by digest under the `pinned` policy, and `FROM` lines
//! rewritten to resolved image IDs. Shell instructions and heredoc bodies are
//! never rewritten.
use std::collections::{BTreeMap, BTreeSet};
use vsdeploy_domain::{Digest, manifest::PullPolicy};

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub(crate) struct ContainerfileError(String);

impl From<&str> for ContainerfileError {
    fn from(reason: &str) -> Self {
        Self(reason.to_owned())
    }
}

fn require(condition: bool, reason: &str) -> Result<(), ContainerfileError> {
    if condition {
        Ok(())
    } else {
        Err(reason.into())
    }
}

/// One logical instruction and the physical lines `start..end` it spans.
struct Instruction {
    start: usize,
    end: usize,
    text: String,
}

/// Reads a Containerfile with its escape rules: parser directives, comments,
/// line continuations and heredoc bodies.
struct Reader<'a> {
    lines: Vec<&'a str>,
    index: usize,
    escape: char,
}

fn without_newline(line: &str) -> &str {
    line.trim_end_matches(['\r', '\n'])
}

fn is_blank_or_comment(line: &str) -> bool {
    let line = line.trim_start();
    line.trim().is_empty() || line.starts_with('#')
}

/// `# name = value` at the start of the file.
fn directive(line: &str) -> Option<(String, &str)> {
    let rest = line.trim().strip_prefix('#')?;
    let (name, value) = rest.split_once('=')?;
    let name = name.trim().to_ascii_lowercase();
    matches!(name.as_str(), "syntax" | "escape" | "check").then_some((name, value.trim()))
}

impl<'a> Reader<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            lines: text.split_inclusive('\n').collect(),
            index: 0,
            escape: '\\',
        }
    }

    fn read(mut self) -> Result<Vec<Instruction>, ContainerfileError> {
        self.directives()?;
        let mut instructions = Vec::new();
        while self.index < self.lines.len() {
            if is_blank_or_comment(self.lines[self.index]) {
                self.index += 1;
                continue;
            }
            let start = self.index;
            let text = self.logical()?;
            self.heredocs(&text)?;
            instructions.push(Instruction {
                start,
                end: self.index,
                text,
            });
        }
        Ok(instructions)
    }

    fn directives(&mut self) -> Result<(), ContainerfileError> {
        let mut seen_escape = false;
        while let Some((name, value)) = self.lines.get(self.index).and_then(|l| directive(l)) {
            if name == "escape" {
                require(!seen_escape, "invalid escape directive")?;
                self.escape = match value {
                    "\\" => '\\',
                    "`" => '`',
                    _ => return Err("invalid escape directive".into()),
                };
                seen_escape = true;
            }
            self.index += 1;
        }
        Ok(())
    }

    /// Join one instruction's continued lines; comments and blank lines inside
    /// a continuation are skipped.
    fn logical(&mut self) -> Result<String, ContainerfileError> {
        let mut text = String::new();
        let mut line = self.lines[self.index].trim_start();
        loop {
            self.index += 1;
            let tail = without_newline(line).trim_end_matches([' ', '\t']);
            let continued = tail
                .strip_suffix(self.escape)
                .filter(|rest| !rest.ends_with(self.escape));
            let Some(rest) = continued else {
                text.push_str(without_newline(line));
                return Ok(text);
            };
            text.push_str(rest);
            while self
                .lines
                .get(self.index)
                .is_some_and(|l| is_blank_or_comment(l))
            {
                self.index += 1;
            }
            line = self
                .lines
                .get(self.index)
                .ok_or("unterminated Containerfile continuation")?;
        }
    }

    /// Skip the heredoc bodies of a `RUN`, `COPY` or `ADD`, even if they
    /// contain `FROM`.
    fn heredocs(&mut self, text: &str) -> Result<(), ContainerfileError> {
        let mut words = text.split_whitespace();
        let mut command = words.next().unwrap_or_default();
        if command.eq_ignore_ascii_case("ONBUILD") {
            command = words.next().unwrap_or_default();
        }
        if !["RUN", "COPY", "ADD"]
            .iter()
            .any(|name| command.eq_ignore_ascii_case(name))
        {
            return Ok(());
        }
        // Shell syntax errors belong to the builder; such a line has no heredoc.
        for (strip_tabs, delimiter) in shell_words(text)
            .unwrap_or_default()
            .iter()
            .filter_map(|word| heredoc(word))
        {
            loop {
                let body = self
                    .lines
                    .get(self.index)
                    .ok_or("unterminated Containerfile heredoc")?;
                self.index += 1;
                let body = without_newline(body);
                let body = if strip_tabs {
                    body.trim_start_matches('\t')
                } else {
                    body
                };
                if body == delimiter {
                    break;
                }
            }
        }
        Ok(())
    }
}

/// Words split at whitespace outside quotes; quotes stay in the word. `None`
/// for an unclosed quote.
fn shell_words(text: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    for c in text.chars() {
        match quote {
            Some(open) if c == open => quote = None,
            None if c == '\'' || c == '"' => quote = Some(c),
            None if c.is_whitespace() => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
                continue;
            }
            Some(_) | None => {}
        }
        word.push(c);
    }
    if quote.is_some() {
        return None;
    }
    if !word.is_empty() {
        words.push(word);
    }
    Some(words)
}

/// `[N]<<[-]DELIMITER`: whether leading tabs are stripped, and the delimiter.
fn heredoc(word: &str) -> Option<(bool, &str)> {
    let rest = word
        .trim_start_matches(|c: char| c.is_ascii_digit())
        .strip_prefix("<<")?;
    let (strip_tabs, rest) = match rest.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, rest),
    };
    for quote in ['\'', '"'] {
        if let Some(inner) = rest.strip_prefix(quote) {
            let inner = inner.strip_suffix(quote)?;
            return (!inner.is_empty() && !inner.contains(quote)).then_some((strip_tabs, inner));
        }
    }
    let mut chars = rest.chars();
    let first = chars.next()?;
    let valid = (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    valid.then_some((strip_tabs, rest))
}

fn is_pinned(image: &str) -> bool {
    image
        .rsplit_once("@sha256:")
        .is_some_and(|(_, digest)| digest.parse::<Digest>().is_ok())
}

fn is_stage_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c))
}

/// Check a Containerfile and return its external base images in order.
pub(crate) fn base_images(text: &str, pull: PullPolicy) -> Result<Vec<String>, ContainerfileError> {
    let mut stages = BTreeSet::new();
    let mut count = 0_usize;
    // The name of the stage being built, which is no earlier one.
    let mut own: Option<String> = None;
    let mut images = Vec::new();
    for instruction in Reader::new(text).read()? {
        let words: Vec<&str> = instruction.text.split_whitespace().collect();
        let Some(command) = words.first() else {
            continue;
        };
        if command.eq_ignore_ascii_case("FROM") {
            stages.extend(own.take());
            own = from(&words, pull, &stages, &mut images).map_err(|error| {
                ContainerfileError(format!("line {}: {error}", instruction.start + 1))
            })?;
            count += 1;
        } else if command.eq_ignore_ascii_case("COPY") {
            for origin in words.iter().filter_map(|w| w.strip_prefix("--from=")) {
                require(
                    earlier(&stages, count.saturating_sub(1), origin),
                    "COPY --from must name an earlier FROM stage",
                )?;
            }
        } else if command.eq_ignore_ascii_case("RUN") {
            for origin in mounted(&instruction.text) {
                if !earlier(&stages, count.saturating_sub(1), &origin) {
                    return Err(ContainerfileError(format!(
                        "line {}: RUN --mount from={origin} names no earlier FROM stage; to mount \
                         from an image, add FROM IMAGE AS STAGE above and write from=STAGE",
                        instruction.start + 1
                    )));
                }
            }
        }
    }
    require(count > 0, "the Containerfile must contain FROM")?;
    Ok(images)
}

/// Whether `origin` names one of the `count` finished stages, by name or by
/// number.
fn earlier(stages: &BTreeSet<String>, count: usize, origin: &str) -> bool {
    stages.contains(&origin.to_ascii_lowercase())
        || origin.parse::<usize>().is_ok_and(|index| index < count)
}

/// The options between an instruction's name and its command, without their
/// quotes. The command is not read: what it quotes or comments out is the
/// shell's.
fn options(instruction: &str) -> Vec<String> {
    let start = instruction.trim_start();
    let mut rest = start
        .split_once(char::is_whitespace)
        .map_or("", |(_, rest)| rest)
        .trim_start();
    let mut options = Vec::new();
    while rest.starts_with("--") {
        let mut option = String::new();
        let mut quote = None;
        let mut end = rest.len();
        let mut chars = rest.char_indices();
        while let Some((at, c)) = chars.next() {
            match quote {
                Some(open) if c == open => quote = None,
                None if c == '"' || c == '\'' => quote = Some(c),
                None if c.is_whitespace() => {
                    end = at;
                    break;
                }
                _ if c == '\\' => option.extend(chars.next().map(|(_, c)| c)),
                Some(_) | None => option.push(c),
            }
        }
        options.push(option);
        rest = rest[end..].trim_start();
    }
    options
}

/// What the mounts of a `RUN` name in `from`.
fn mounted(run: &str) -> Vec<String> {
    options(run)
        .into_iter()
        .filter_map(|word| word.strip_prefix("--mount=").map(str::to_owned))
        .flat_map(|mount| {
            let origins = mount
                .split(',')
                .filter_map(|part| part.strip_prefix("from="));
            origins.map(str::to_owned).collect::<Vec<_>>()
        })
        .collect()
}

/// Whether an `ADD` fetches a remote source (a URL or a Git repository):
/// content no build key covers (D24).
pub(crate) fn reads_remote_sources(text: &str) -> Result<bool, ContainerfileError> {
    Ok(Reader::new(text).read()?.iter().any(|instruction| {
        let mut words = instruction.text.split_whitespace();
        words
            .next()
            .is_some_and(|command| command.eq_ignore_ascii_case("ADD"))
            && words
                .filter(|word| !word.starts_with("--"))
                .any(|word| word.contains("://") || word.starts_with("git@"))
    }))
}

fn from(
    words: &[&str],
    pull: PullPolicy,
    stages: &BTreeSet<String>,
    images: &mut Vec<String>,
) -> Result<Option<String>, ContainerfileError> {
    require(
        words.len() == 2 || words.len() == 4 && words[2].eq_ignore_ascii_case("AS"),
        "write FROM IMAGE or FROM IMAGE AS STAGE; --platform and other options are not supported",
    )?;
    let image = words[1];
    let lower = image.to_ascii_lowercase();
    if !stages.contains(&lower) && lower != "scratch" {
        if image.contains(['$', '"', '\'', '`', '\\']) {
            return Err(ContainerfileError(format!(
                "{image} is not a literal image: build arguments and quotes are not read in \
                 FROM; write the image itself"
            )));
        }
        if !image.contains('/') {
            return Err(ContainerfileError(format!(
                "{image} names no registry; write docker.io/library/{image} for the image of \
                 Docker Hub"
            )));
        }
        match pull {
            PullPolicy::Pinned if !is_pinned(image) => {
                return Err(ContainerfileError(format!(
                    "{image} is not pinned by digest, which pull = \"pinned\" needs; write \
                     {image}@sha256:DIGEST or use pull = \"refresh\""
                )));
            }
            PullPolicy::Pinned | PullPolicy::Refresh => {}
        }
        if !images.iter().any(|known| known == image) {
            images.push(image.to_owned());
        }
    }
    let Some(stage) = words.get(3) else {
        return Ok(None);
    };
    require(is_stage_name(stage), "invalid FROM stage name")?;
    Ok(Some(stage.to_ascii_lowercase()))
}

/// Replace the image of each `FROM` that names a resolved image by its ID;
/// every other byte stays as it is.
pub(crate) fn pin(
    text: &str,
    resolved: &BTreeMap<String, Digest>,
) -> Result<String, ContainerfileError> {
    let mut lines: Vec<String> = text.split_inclusive('\n').map(String::from).collect();
    for instruction in Reader::new(text).read()?.into_iter().rev() {
        let mut words: Vec<String> = instruction
            .text
            .split_whitespace()
            .map(String::from)
            .collect();
        let is_from = words
            .first()
            .is_some_and(|w| w.eq_ignore_ascii_case("FROM"));
        if let (true, Some(id)) = (is_from, words.get(1).and_then(|w| resolved.get(w))) {
            words[1] = id.to_string();
            lines.splice(instruction.start..instruction.end, [words.join(" ") + "\n"]);
        }
    }
    Ok(lines.concat())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PINNED: &str = "registry.example/base@sha256:0000000000000000000000000000000000000000000000000000000000000000";

    #[test]
    fn an_add_of_a_url_or_repository_is_a_remote_source() {
        let local =
            "FROM a\nADD app.tar.gz /app\nCOPY https.txt /x\nRUN curl https://example.org\n";
        assert!(!reads_remote_sources(local).unwrap());
        for remote in [
            "FROM a\nADD https://example.org/app.tar.gz /app\n",
            "FROM a\nadd --chown=1:1 \\\n  http://example.org/x /x\n",
            "FROM a\nADD git@example.org:repo.git /src\n",
        ] {
            assert!(reads_remote_sources(remote).unwrap(), "{remote}");
        }
    }

    #[test]
    fn external_images_are_collected_once_and_stages_are_not_images() {
        let text = format!(
            "# syntax=docker/dockerfile:1\nFROM {PINNED} AS build\nRUN make\n\
             FROM build AS test\nFROM scratch\nCOPY --from=build /a /a\nCOPY --from=1 /b /b\n\
             from {PINNED}\n"
        );
        assert_eq!(base_images(&text, PullPolicy::Pinned).unwrap(), [PINNED]);
    }

    #[test]
    fn literal_qualified_and_pinned_bases_are_required() {
        for (text, pull) in [
            ("RUN true\n", PullPolicy::Refresh),
            ("FROM --platform=linux/amd64 a/b\n", PullPolicy::Refresh),
            ("FROM ${BASE}/x\n", PullPolicy::Refresh),
            ("FROM debian\n", PullPolicy::Refresh),
            ("FROM docker.io/library/debian:13\n", PullPolicy::Pinned),
            ("FROM a/b AS 1bad\n", PullPolicy::Refresh),
            ("FROM a/b\nCOPY --from=later /x /x\n", PullPolicy::Refresh),
            ("FROM a/b\nCOPY --from=1 /x /x\n", PullPolicy::Refresh),
            ("FROM a/b\nRUN x \\\n", PullPolicy::Refresh),
            ("FROM a/b\nRUN <<EOF\nno end\n", PullPolicy::Refresh),
            ("# escape=x\nFROM a/b\n", PullPolicy::Refresh),
        ] {
            assert!(base_images(text, pull).is_err(), "{text}");
        }
        let refresh = base_images("FROM docker.io/library/debian:13\n", PullPolicy::Refresh);
        assert_eq!(refresh.unwrap(), ["docker.io/library/debian:13"]);
    }

    /// An image named in a mount would be neither resolved nor part of the
    /// build key, so a changed tag would go unnoticed.
    #[test]
    fn a_mount_comes_from_an_earlier_stage() {
        let of = |run: &str| {
            let text = format!("FROM a/tools AS tools\nFROM a/b AS own\n{run}\n");
            base_images(&text, PullPolicy::Refresh)
        };
        for run in [
            "RUN --mount=type=bind,from=tools,target=/t /t/x",
            "RUN --mount=type=bind,from=0,target=/t \\\n  --mount=type=cache,target=/c make",
            "RUN --network=none --mount='type=bind,from=Tools,target=/t' make",
            "RUN make --mount=type=bind,from=elsewhere",
            "RUN --mount=type=secret,id=from=x make",
        ] {
            assert_eq!(of(run).unwrap(), ["a/tools", "a/b"], "{run}");
        }
        for run in [
            "RUN --mount=type=bind,from=docker.io/library/node:22,target=/t make",
            "run --network=none --mount=\"type=cache,from=later\" make",
            "RUN --mount=type=bind,from=2,target=/t make",
            // The stage itself is no earlier one.
            "RUN --mount=type=bind,from=1,target=/t make",
            "RUN --mount=type=bind,from=own,target=/t make",
            // What the shell reads takes no option away.
            "RUN --mount=type=bind,from=a/c,target=/t make # don't",
            "RUN --mount=type=bind,from=a/c,target=/t echo \"open",
        ] {
            let refused = of(run).unwrap_err().to_string();
            assert!(
                refused.starts_with("line 3: RUN --mount from="),
                "{refused}"
            );
            assert!(refused.contains("add FROM IMAGE AS STAGE"), "{refused}");
        }
    }

    #[test]
    fn a_refused_base_is_named_with_what_to_write() {
        let refused = |text, pull| base_images(text, pull).unwrap_err().to_string();
        let text = refused("# base\nFROM node:22-alpine\n", PullPolicy::Refresh);
        assert_eq!(
            text,
            "line 2: node:22-alpine names no registry; write \
             docker.io/library/node:22-alpine for the image of Docker Hub"
        );
        let text = refused("FROM ghcr.io/a/b:1\n", PullPolicy::Pinned);
        assert!(text.contains("write ghcr.io/a/b:1@sha256:DIGEST"), "{text}");
        let text = refused("ARG V=1\nFROM a/b:$V\n", PullPolicy::Refresh);
        assert!(
            text.starts_with("line 2: a/b:$V is not a literal image"),
            "{text}"
        );
    }

    #[test]
    fn heredocs_continuations_and_escape_directives_are_respected() {
        let text = "# escape=`\nFROM a/b\nRUN <<-'EOT' cat\n\tFROM c/d\n\tEOT\nRUN echo `\n  # note\n  done\nCOPY <<EOF /x\nFROM e/f\nEOF\n";
        assert_eq!(base_images(text, PullPolicy::Refresh).unwrap(), ["a/b"]);
        let quoted = "FROM a/b\nRUN echo \"<<EOF\"\nFROM c/d\n";
        assert_eq!(
            base_images(quoted, PullPolicy::Refresh).unwrap(),
            ["a/b", "c/d"]
        );
    }

    #[test]
    fn pinning_rewrites_only_resolved_from_lines() {
        let text = "FROM a/b \\\n  AS build\nRUN echo FROM a/b\nFROM build\nFROM c/d\n";
        let id = Digest::of(b"image");
        let resolved = BTreeMap::from([("a/b".to_owned(), id)]);
        assert_eq!(
            pin(text, &resolved).unwrap(),
            format!("FROM {id} AS build\nRUN echo FROM a/b\nFROM build\nFROM c/d\n")
        );
    }
}
