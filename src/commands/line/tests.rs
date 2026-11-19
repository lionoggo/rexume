use super::*;

fn words(argv: &[&str]) -> Vec<String> {
    argv.iter().map(|word| (*word).to_owned()).collect()
}

fn text(shell: Shell, cd: Option<&str>, argv: &[&str]) -> Option<String> {
    line(shell, cd, &words(argv))
        .map(|line| line.trim_start_matches(['\u{5}', '\u{15}']).to_owned())
}

#[test]
fn names_a_login_shell_by_its_argv0_or_path() {
    assert_eq!(Shell::from_name("-zsh"), Some(Shell::Zsh));
    assert_eq!(Shell::from_name("/bin/bash"), Some(Shell::Bash));
    assert_eq!(Shell::from_name("-fish"), Some(Shell::Fish));
    assert_eq!(Shell::from_name("-nu"), None);
    assert_eq!(Shell::from_name(""), None);
}

#[test]
fn the_line_clears_the_editor_and_never_presses_return() {
    let typed = line(Shell::Zsh, None, &words(&["nvim", "main.rs"])).unwrap();
    assert_eq!(typed, "\u{5}\u{15}nvim main.rs");
    assert!(!typed.contains(['\r', '\n']));
}

#[test]
fn plain_words_stay_as_they_are_and_others_are_quoted() {
    let argv = [
        "/opt/homebrew/bin/nvim",
        "-c",
        "a b",
        "it's",
        "",
        "$HOME",
        "a=b",
        "=ls",
        "~",
    ];
    assert_eq!(
        text(Shell::Bash, None, &argv).unwrap(),
        r#"/opt/homebrew/bin/nvim -c 'a b' 'it'\''s' '' '$HOME' a=b '=ls' '~'"#
    );
    assert_eq!(
        text(Shell::Zsh, None, &argv),
        text(Shell::Bash, None, &argv)
    );
}

#[test]
fn fish_escapes_a_quote_and_a_backslash_in_single_quotes() {
    assert_eq!(
        text(Shell::Fish, None, &["echo", r"it's a\b", "(x)"]).unwrap(),
        r"echo 'it\'s a\\b' '(x)'"
    );
}

#[test]
fn a_directory_changes_first() {
    assert_eq!(
        text(
            Shell::Zsh,
            Some("/Users/me/my proj"),
            &["npm", "run", "dev"]
        )
        .unwrap(),
        "cd '/Users/me/my proj' && npm run dev"
    );
}

#[test]
fn a_word_that_is_not_text_is_never_typed() {
    for bad in [
        "a\nb",
        "a\rb",
        "a\tb",
        "a\u{1b}[31m",
        "a\u{7f}",
        "\u{9b}",
        "bad\u{fffd}",
    ] {
        assert!(
            line(Shell::Zsh, None, &words(&["echo", bad])).is_none(),
            "{bad:?}"
        );
        assert!(
            line(Shell::Fish, Some(bad), &words(&["echo"])).is_none(),
            "{bad:?}"
        );
    }
    assert!(line(Shell::Zsh, None, &[]).is_none());
    assert!(typeable("日本語 text"));
}

/// What each installed shell reads back from the quoted words, checked by running it: the claim of
/// `quote` is that the shell sees the word that ran.
#[test]
fn an_installed_shell_reads_back_every_quoted_word() {
    let words = [
        "a b",
        "it's",
        "$HOME",
        "~",
        "~root",
        "=ls",
        "a=b",
        "\\",
        "a\\b",
        "\\'",
        "\"",
        "*",
        "?",
        "[x]",
        "{a,b}",
        "!",
        "!!",
        "#x",
        "x #y",
        "日本 語",
        "%1",
        "`id`",
        "$(id)",
        "a;b",
        "&",
        "|",
        "<",
        ">",
        "(",
        ")",
        "'",
        "''",
        "-n",
        "--",
        "@",
        "^",
        "a\\nb",
    ];
    let mut ran = 0;
    for (shell, name) in [
        (Shell::Zsh, "zsh"),
        (Shell::Bash, "bash"),
        (Shell::Fish, "fish"),
    ] {
        let Ok(path) = which::which(name) else {
            continue;
        };
        let quoted: Vec<String> = words.iter().map(|word| quote(shell, word)).collect();
        let script = format!("printf '%s\\n' {}", quoted.join(" "));
        let output = std::process::Command::new(path)
            .args(["-c", &script])
            .output()
            .expect("the shell runs");
        assert!(
            output.status.success(),
            "{name}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let read: Vec<String> = String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(str::to_owned)
            .collect();
        assert_eq!(read, words, "{name}");
        ran += 1;
    }
    assert!(ran > 0, "no zsh, bash, or fish is installed");
}
