/// The login shells whose quoting the line knows. Rex starts the shell, so its name is the
/// foreground's `argv0` in a restored pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shell {
    Zsh,
    Bash,
    Fish,
}

impl Shell {
    /// `-zsh`, `zsh`, and `/bin/zsh` name the same shell.
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        let name = name.trim_start_matches('-');
        match name.rsplit('/').next()? {
            "zsh" => Some(Self::Zsh),
            "bash" => Some(Self::Bash),
            "fish" => Some(Self::Fish),
            _ => None,
        }
    }
}

/// A character the shell would take for a key rather than for text: a newline would submit the
/// line, a tab would complete it, an escape would start a sequence. A replacement character stands
/// for bytes that were not UTF-8, so the line would not name the argument that ran.
pub(crate) fn typeable(word: &str) -> bool {
    !word.chars().any(|c| c.is_control() || c == '\u{fffd}')
}

fn safe(c: char, first: bool) -> bool {
    c.is_ascii_alphanumeric() || "_+,./:-".contains(c) || (!first && "=@%".contains(c))
}

/// A word the shell reads back as `word`. A word of characters that mean nothing to any of the
/// three shells stays as it is; any other goes in single quotes, where only the quote itself, and
/// in fish the backslash, need an escape.
fn quote(shell: Shell, word: &str) -> String {
    let plain = !word.is_empty()
        && word
            .chars()
            .enumerate()
            .all(|(index, c)| safe(c, index == 0));
    if plain {
        return word.to_owned();
    }
    let mut quoted = String::from("'");
    for c in word.chars() {
        match (shell, c) {
            (Shell::Fish, '\\') => quoted.push_str("\\\\"),
            (Shell::Fish, '\'') => quoted.push_str("\\'"),
            (_, '\'') => quoted.push_str("'\\''"),
            _ => quoted.push(c),
        }
    }
    quoted.push('\'');
    quoted
}

/// What a restore types: Ctrl-E and Ctrl-U, which empty the line editor's line, then the command
/// line with no Return. `cd` is the directory to change to first, `None` when the shell is already
/// there. `None` when a word holds a character that is not text.
pub(crate) fn line(shell: Shell, cd: Option<&str>, argv: &[String]) -> Option<String> {
    if argv.is_empty() || !argv.iter().map(String::as_str).chain(cd).all(typeable) {
        return None;
    }
    let words: Vec<String> = argv.iter().map(|word| quote(shell, word)).collect();
    let command = words.join(" ");
    let text = match cd {
        Some(dir) => format!("cd {} && {command}", quote(shell, dir)),
        None => command,
    };
    Some(format!("\u{5}\u{15}{text}"))
}

#[cfg(test)]
mod tests;
