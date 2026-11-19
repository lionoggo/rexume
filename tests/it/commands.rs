use std::time::Duration;

use serde_json::{Value, json};

use crate::common::{Daemon, Server, db, query, rexume, wait_until};
use crate::restore::{WAIT, agents, restart, screen};

fn config(args: &[&str], state: &std::path::Path) -> std::process::Output {
    let state = state.to_string_lossy();
    let mut full = vec!["config"];
    full.extend_from_slice(args);
    full.extend(["--state-dir", &state]);
    rexume(&full, &[], "")
}

fn json_of(output: &std::process::Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn the_subcommands_change_and_show_the_exclusions_and_the_switch() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    let shown = json_of(&config(&["commands", "ignore", "ssh"], &state));
    assert_eq!(shown["ignored"], json!(["ssh"]));
    assert_eq!(shown["enabled"], true);
    db(&state)
        .execute(
            "INSERT INTO command (block_lineage, instance_id, pid, name, argv, cwd)
             VALUES ('b', 'i', 1, 'nvim', '[\"nvim\",\"SECRET\"]', '/work')",
            [],
        )
        .unwrap();
    let listed = config(&["show"], &state);
    let text = String::from_utf8_lossy(&listed.stdout).into_owned();
    assert!(!text.contains("SECRET"), "{text}");
    assert_eq!(
        json_of(&listed)["commands"],
        json!([{ "pane": "b", "name": "nvim", "cwd": "/work" }])
    );
    assert_eq!(
        json_of(&config(&["commands", "off"], &state))["commands"],
        json!([])
    );
    assert_eq!(
        json_of(&config(&["commands", "on"], &state))["enabled"],
        true
    );
    assert_eq!(
        json_of(&config(&["commands", "unignore", "ssh"], &state))["ignored"],
        json!([])
    );
}

#[test]
fn a_bad_name_fails_and_no_subcommand_needs_a_terminal() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    let bad = config(&["commands", "ignore", "/usr/bin/ssh"], &state);
    assert_eq!(bad.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&bad.stderr).contains("file name"));
    let asked = config(&[], &state);
    assert_eq!(asked.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&asked.stderr).into_owned();
    assert!(
        stderr.starts_with("rexume: ") && stderr.contains("needs a terminal"),
        "{stderr}"
    );
    assert!(asked.stdout.is_empty());
}

#[test]
#[ignore = "needs a Rex server"]
fn a_program_the_crash_cut_off_comes_back_as_a_line_that_waits_for_return() {
    comes_back_as_a_line_that_waits_for_return(true);
}

#[test]
#[ignore = "needs a Rex server"]
fn a_program_a_normal_stop_ended_comes_back_as_a_line_that_waits_for_return() {
    comes_back_as_a_line_that_waits_for_return(false);
}

fn comes_back_as_a_line_that_waits_for_return(crash: bool) {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    let bin = dir.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let mut server = Server::start(dir.path(), Some(&bin));
    let daemon = Daemon::start(&server, &state);
    wait_until("the daemon's first epoch", WAIT, || {
        query::<i64>(&state, "SELECT id FROM epoch")
    });
    let (session, blocks, _) = agents(&server, &state, dir.path());
    let pane = |server: &Server, block: &str, method: &str, args: Value| {
        server.call(
            "block.method",
            &json!({ "session_id": session, "block_id": block, "method": method, "args": args }),
        )
    };
    pane(
        &server,
        &blocks[0],
        "write",
        json!({ "data": "sleep 31337\r" }),
    );
    let recorded = wait_until("the program to be recorded", WAIT, || {
        query::<String>(
            &state,
            &format!(
                "SELECT argv FROM command WHERE block_lineage = '{}' AND name = 'sleep'",
                blocks[0]
            ),
        )
    });
    assert_eq!(recorded, r#"["sleep","31337"]"#);

    restart(&mut server, &state, &bin, 1, crash);
    wait_until("the line to be typed", WAIT, || {
        query::<String>(
            &state,
            &format!(
                "SELECT state FROM command_restore WHERE block_lineage = '{}' AND state = 'typed'",
                blocks[0]
            ),
        )
    });
    wait_until("the line to show", WAIT, || {
        screen(&server, &session, &blocks[0])
            .contains("sleep 31337")
            .then_some(())
    });
    let process = pane(&server, &blocks[0], "process", json!({}));
    let shell = process["foreground"]["argv0"].as_str().unwrap_or_default();
    assert!(
        shell.starts_with('-'),
        "the program ran without Return: {process}"
    );
    assert!(
        !screen(&server, &session, &blocks[1]).contains("sleep"),
        "the other pane was typed into"
    );
    std::thread::sleep(Duration::from_secs(2));
    let typed: i64 = query(
        &state,
        "SELECT COUNT(*) FROM command_restore WHERE state = 'typed'",
    )
    .unwrap();
    assert_eq!(typed, 1);

    pane(&server, &blocks[0], "write", json!({ "data": "\r" }));
    wait_until("the program to run once confirmed", WAIT, || {
        let process = pane(&server, &blocks[0], "process", json!({}));
        (process["foreground"]["name"] == "sleep").then_some(())
    });
    drop(daemon);
}

/// A session of `n` shells side by side, nested as splits.
fn panes(
    server: &Server,
    state: &std::path::Path,
    cwd: &std::path::Path,
    n: usize,
) -> (String, Vec<String>) {
    let mut layout = crate::common::shell_block(&format!("p{}", n - 1), cwd);
    for i in (0..n - 1).rev() {
        layout = json!({ "split": { "direction": "horizontal", "ratio": 0.5,
            "before": crate::common::shell_block(&format!("p{i}"), cwd), "after": layout } });
    }
    let created = server.call(
        "session.create",
        &json!({ "label": "many", "initial_windows": [{ "layout": layout }] }),
    );
    let session = created["session_id"].as_str().unwrap().to_owned();
    let blocks: Vec<String> = created["initial_windows"][0]["block_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b.as_str().unwrap().to_owned())
        .collect();
    let refs: Vec<&str> = blocks.iter().map(String::as_str).collect();
    crate::common::shell_pids(server, state, &session, &refs);
    (session, blocks)
}

fn recorded(state: &std::path::Path, block: &str) -> Option<String> {
    query::<String>(
        state,
        &format!("SELECT name FROM command WHERE block_lineage = '{block}'"),
    )
}

/// The scenario's programs: a file to open, `nvim` on the panes' `PATH`, a program named like an
/// agent's, which never comes back as a line, and a `node` that can rewrite its title, if any.
fn programs(
    dir: &std::path::Path,
) -> (std::path::PathBuf, std::path::PathBuf, Option<&'static str>) {
    std::fs::write(dir.join("notes.txt"), "notes\n").unwrap();
    let state = dir.join("state");
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    // A program named like an agent's, which never comes back as a line.
    std::fs::copy("/bin/sleep", bin.join("codex")).unwrap();
    let nvim = [
        "/opt/homebrew/bin/nvim",
        "/usr/local/bin/nvim",
        "/usr/bin/nvim",
    ]
    .into_iter()
    .find(|p| std::path::Path::new(p).exists())
    .expect("the scenario needs nvim");
    std::os::unix::fs::symlink(nvim, bin.join("nvim")).unwrap();
    let node = [
        "/opt/homebrew/bin/node",
        "/usr/local/bin/node",
        "/usr/bin/node",
    ]
    .into_iter()
    .find(|p| std::path::Path::new(p).exists());
    (state, bin, node)
}

#[test]
#[ignore = "needs a Rex server"]
fn each_program_comes_back_as_its_own_line_and_the_rest_keep_their_shell() {
    let dir = tempfile::tempdir().unwrap();
    let (state, bin, node) = programs(dir.path());
    let mut server = Server::start(dir.path(), Some(&bin));
    let daemon = Daemon::start(&server, &state);
    wait_until("the daemon's first epoch", WAIT, || {
        query::<i64>(&state, "SELECT id FROM epoch")
    });
    let (session, blocks) = panes(&server, &state, dir.path(), 5);
    let type_in = |server: &Server, block: &str, text: &str| {
        server.call(
            "block.method",
            &json!({ "session_id": session, "block_id": block, "method": "write",
                     "args": { "data": format!("{text}\r") } }),
        );
    };
    type_in(&server, &blocks[0], "nvim -u NONE notes.txt");
    type_in(&server, &blocks[1], "less notes.txt");
    let title = node.map(|node| {
        format!("{node} -e \"process.title='npm run dev --port 5180'; setInterval(()=>{{}},1000)\"")
    });
    type_in(
        &server,
        &blocks[2],
        title.as_deref().unwrap_or("sleep 31337"),
    );
    type_in(&server, &blocks[3], "codex 600");
    type_in(&server, &blocks[4], "perl -e 'sleep 600' 'a b'");
    for (block, name) in [
        (&blocks[0], "nvim"),
        (&blocks[1], "less"),
        (&blocks[4], "perl"),
    ] {
        wait_until(&format!("{name} to be recorded"), WAIT, || {
            recorded(&state, block).filter(|n| n == name)
        });
    }
    json_of(&config(&["commands", "ignore", "less"], &state));
    assert_eq!(
        recorded(&state, &blocks[1]),
        None,
        "an ignored program is forgotten"
    );
    std::thread::sleep(Duration::from_secs(2));
    if node.is_some() {
        assert_eq!(
            recorded(&state, &blocks[2]),
            None,
            "a rewritten title is recorded"
        );
    }
    assert_eq!(
        recorded(&state, &blocks[3]),
        None,
        "an agent's name is recorded"
    );

    restart(&mut server, &state, &bin, 1, true);
    let typed = wait_until("the lines to be typed", WAIT, || {
        query::<i64>(
            &state,
            "SELECT COUNT(*) FROM command_restore WHERE state = 'typed'",
        )
        .filter(|n| *n >= 2)
    });
    std::thread::sleep(Duration::from_secs(2));
    let shown = |block: &str| screen(&server, &session, block);
    wait_until("the nvim line", WAIT, || {
        shown(&blocks[0])
            .contains("nvim -u NONE notes.txt")
            .then_some(())
    });
    wait_until("the perl line", WAIT, || {
        shown(&blocks[4])
            .contains("perl -e 'sleep 600' 'a b'")
            .then_some(())
    });
    assert_eq!(typed, 2, "only nvim and perl come back");
    for block in &blocks[1..4] {
        let text = shown(block);
        assert!(
            !text.contains("less") && !text.contains("npm") && !text.contains("codex"),
            "a line was typed: {text}"
        );
    }
    drop(daemon);
}
