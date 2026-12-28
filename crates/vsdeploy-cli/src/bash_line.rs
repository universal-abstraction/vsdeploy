//! The line bash is completing, read and written as bash does. bash hands a
//! completion function the line as it was typed and takes a piece of text
//! to put into it, so quotes are undone and made here. A name comes from a
//! server: in the line it must stay one word, whatever it contains.

/// The words before the cursor, without the name of the command.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Line {
    /// Without their quotes; the last one is being typed.
    pub(crate) words: Vec<String>,
    /// The last one as it was typed.
    raw: String,
    open: Option<Open>,
}

/// A quote of the last word that is not closed yet.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Open {
    quote: char,
    /// The word up to and with the quote, as it was typed and as it is meant.
    raw: String,
    meant: String,
}

impl Line {
    pub(crate) fn read(line: &str) -> Self {
        let mut words = Vec::new();
        let (mut word, mut raw) = (String::new(), String::new());
        let mut open: Option<Open> = None;
        let mut chars = line.chars().peekable();
        while let Some(next) = chars.next() {
            if open.is_none() && next.is_ascii_whitespace() {
                if !raw.is_empty() {
                    words.push(std::mem::take(&mut word));
                    raw.clear();
                }
                continue;
            }
            raw.push(next);
            let quote = open.as_ref().map(|open| open.quote);
            match (quote, next) {
                (Some(quote), next) if next == quote => open = None,
                (None, '"' | '\'') => {
                    open = Some(Open {
                        quote: next,
                        raw: raw.clone(),
                        meant: word.clone(),
                    });
                }
                (None, '\\') => {
                    if let Some(next) = chars.next() {
                        raw.push(next);
                        word.push(next);
                    }
                }
                (Some('"'), '\\') if chars.peek().is_some_and(|it| "\"\\$`".contains(*it)) => {
                    if let Some(next) = chars.next() {
                        raw.push(next);
                        word.push(next);
                    }
                }
                _ => word.push(next),
            }
        }
        words.push(word);
        // The command itself.
        words.remove(0);
        Self { words, raw, open }
    }

    /// What bash is to put in the place of `replaced`, the end of the last
    /// word that it takes for a word of its own (it also ends one at `=` or
    /// `:`), so that the whole word means `candidate`. `None` when no such
    /// text exists.
    pub(crate) fn write(&self, candidate: &str, replaced: &str) -> Option<String> {
        let whole = match &self.open {
            Some(open) => {
                let rest = candidate.strip_prefix(&open.meant)?;
                format!("{}{}", open.raw, quoted(rest, open.quote)?)
            }
            None => escaped(candidate),
        };
        let kept = self.raw.strip_suffix(replaced)?;
        whole.strip_prefix(kept).map(str::to_owned)
    }
}

/// Inside of an open quote, which bash closes itself.
fn quoted(text: &str, quote: char) -> Option<String> {
    if quote == '\'' {
        return Some(text.replace('\'', r"'\''"));
    }
    // Between double quotes nothing keeps `!` from naming an earlier command.
    if text.contains('!') {
        return None;
    }
    let mut out = String::new();
    for next in text.chars() {
        if "\"\\$`".contains(next) {
            out.push('\\');
        }
        out.push(next);
    }
    Some(out)
}

fn escaped(text: &str) -> String {
    let mut out = String::new();
    for next in text.chars() {
        if !next.is_alphanumeric() && !"/._-=:@%+,".contains(next) {
            out.push('\\');
        }
        out.push(next);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_lose_their_quotes_as_in_bash() {
        for (line, words) in [
            ("vsd ", vec![""]),
            ("vsd stop w", vec!["stop", "w"]),
            ("vsd  stop ", vec!["stop", ""]),
            (r#"vsd -t "box/main" w"#, vec!["-t", "box/main", "w"]),
            (r"vsd My\ s", vec!["My s"]),
            (r#"vsd "My s"#, vec!["My s"]),
            (r#"vsd "a\$b\c" 'd\e"#, vec![r"a$b\c", r"d\e"]),
            ("vsd --target=b", vec!["--target=b"]),
            ("vsd -p app=bl", vec!["-p", "app=bl"]),
            ("vsd '' x", vec!["", "x"]),
        ] {
            assert_eq!(Line::read(line).words, words, "{line}");
        }
    }

    #[test]
    fn a_name_stays_one_word_whatever_it_contains() {
        let name = r#"a $(id)`x`"'\ b/web"#;
        let write = |line: &str, replaced: &str| Line::read(line).write(name, replaced).unwrap();
        for (line, replaced, before) in [
            ("vsd stop ", "", ""),
            ("vsd stop a", "a", ""),
            ("vsd stop \"a", "a", "\""),
            ("vsd stop 'a", "a", "'"),
        ] {
            let end = before;
            let line = format!("vsd stop {before}{}{end}", write(line, replaced));
            assert_eq!(Line::read(&line).words, ["stop", name], "{line}");
            // bash agrees, and runs nothing.
            let script = format!("vsd() {{ printf %s \"$2\"; }}; {line}");
            let output = std::process::Command::new("bash")
                .args(["--norc", "--noprofile", "-c", &script])
                .output()
                .unwrap();
            assert_eq!(String::from_utf8(output.stdout).unwrap(), name, "{line}");
        }
        assert_eq!(Line::read("vsd \"a").write("a!b", "a"), None);
        assert_eq!(Line::read("vsd a").write("a!b", "a").unwrap(), r"a\!b");
    }

    #[test]
    fn only_the_end_bash_takes_for_a_word_is_replaced() {
        let write = |line: &str, replaced: &str, candidate: &str| {
            Line::read(line).write(candidate, replaced)
        };
        let some = |text: &str| Some(text.to_owned());
        assert_eq!(
            write("vsd --target=b", "b", "--target=box/main"),
            some("box/main")
        );
        assert_eq!(
            write("vsd --target=", "", "--target=box/main"),
            some("box/main")
        );
        assert_eq!(
            write("vsd --target=\"b", "b", "--target=box/main"),
            some("box/main")
        );
        assert_eq!(write("vsd -p app=b", "b", "app=blue"), some("blue"));
        assert_eq!(write("vsd -p app=b", "b", "box/main/app=blue"), None);
    }
}
