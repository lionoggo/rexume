use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::Result;
use serde_json::{Value, json};

use super::{create, hold_command, label, read_output, result_file, start};
use crate::task::tests::fake_rex::{Answer, Calls, connect, methods};

#[test]
fn the_hold_command_waits_then_runs_the_requested_argv() {
    let command = hold_command(
        Path::new("/tmp/result.txt"),
        &[
            "npm".into(),
            "test".into(),
            "--".into(),
            "--watch=false".into(),
        ],
    );
    assert_eq!(
        command,
        [
            "/bin/sh",
            "-c",
            super::HOLD,
            "sh",
            "/tmp/result.txt",
            "npm",
            "test",
            "--",
            "--watch=false",
        ]
    );
}

#[test]
fn labels_are_bounded() {
    assert!(label("window", "project checks").is_ok());
    assert_eq!(
        label("window", "").unwrap_err().to_string(),
        "the window label is empty"
    );
    assert_eq!(
        label("pane", &"x".repeat(129)).unwrap_err().to_string(),
        "the pane label is longer than 128 characters"
    );
}

#[test]
fn an_unset_result_file_is_private_and_unique() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let one = result_file(dir.path(), None)?;
    let two = result_file(dir.path(), None)?;
    assert_ne!(one, two);
    assert!(one.starts_with(dir.path().join("runs")));
    assert_eq!(
        std::os::unix::fs::PermissionsExt::mode(
            &std::fs::metadata(dir.path().join("runs"))?.permissions()
        ) & 0o777,
        0o700
    );
    Ok(())
}

#[test]
fn output_is_utf8_and_at_most_one_mib() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("output");
    std::fs::write(&path, "Ran.\n")?;
    assert_eq!(read_output(&path).as_deref(), Some("Ran.\n"));
    std::fs::write(&path, vec![b'x'; (1 << 20) + 1])?;
    assert_eq!(read_output(&path), None);
    std::fs::write(&path, [0xff, 0xfe])?;
    assert_eq!(read_output(&path), None);
    Ok(())
}

fn new_block() -> Value {
    json!({ "session_id": "session:1", "flavor": "com.superlogical.terminal.shell",
        "idempotency_key": "rexume-task-run-k" })
}

fn keys(calls: &Calls) -> Vec<Value> {
    calls
        .lock()
        .unwrap()
        .iter()
        .filter(|(m, _)| m == "session.new_block")
        .map(|(_, p)| p["idempotency_key"].clone())
        .collect()
}

#[test]
fn an_unanswered_creation_is_retried_with_its_key_on_the_same_server() -> Result<()> {
    let (mut rex, calls) = connect(|method, _| match method {
        "session.new_block" => Err("the connection ended".into()),
        "server.status" => Ok(json!({ "instance_id": "i1", "api_revision": 26 })),
        other => Err(format!("unexpected {other} (status=400 code=bad_request)")),
    })?;
    let error = create(&mut rex, "i1", "session.new_block", &new_block()).unwrap_err();
    assert!(format!("{error:#}").contains("whether Rex created the pane is unknown"));
    assert_eq!(
        methods(&calls),
        ["session.new_block", "server.status", "session.new_block"]
    );
    assert_eq!(
        keys(&calls),
        [json!("rexume-task-run-k"), json!("rexume-task-run-k")]
    );
    Ok(())
}

#[test]
fn a_retried_creation_returns_the_pane_rex_replays() -> Result<()> {
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    let (mut rex, calls) = connect(|method, _| match method {
        "session.new_block" if CALLS.fetch_add(1, Ordering::SeqCst) == 0 => {
            Err("the connection ended".into())
        }
        "session.new_block" => Ok(json!({ "block_id": "block:w", "revision": 1 })),
        "server.status" => Ok(json!({ "instance_id": "i1", "api_revision": 37 })),
        other => Err(format!("unexpected {other} (status=400 code=bad_request)")),
    })?;
    let created = create(&mut rex, "i1", "session.new_block", &new_block())?;
    assert_eq!(created["block_id"], "block:w");
    assert_eq!(
        methods(&calls),
        ["session.new_block", "server.status", "session.new_block"]
    );
    Ok(())
}

#[test]
fn an_unanswered_creation_is_not_retried_after_a_restart_or_on_an_old_server() -> Result<()> {
    let restarted: Answer = |method, _| match method {
        "session.new_block" => Err("the connection ended".into()),
        "server.status" => Ok(json!({ "instance_id": "i2", "api_revision": 37 })),
        other => Err(format!("unexpected {other} (status=400 code=bad_request)")),
    };
    let old: Answer = |method, _| match method {
        "session.new_block" => Err("the connection ended".into()),
        "server.status" => Ok(json!({ "instance_id": "i1", "api_revision": 25 })),
        other => Err(format!("unexpected {other} (status=400 code=bad_request)")),
    };
    for (answer, why) in [(restarted, "restarted"), (old, "cannot retry it safely")] {
        let (mut rex, calls) = connect(answer)?;
        let error = create(&mut rex, "i1", "session.new_block", &new_block()).unwrap_err();
        assert!(format!("{error:#}").contains(why), "{error:#}");
        assert_eq!(methods(&calls), ["session.new_block", "server.status"]);
    }
    Ok(())
}

#[test]
fn an_unanswered_start_is_neither_repeated_nor_closed() -> Result<()> {
    let (mut rex, calls) = connect(|method, _| match method {
        "block.method" => Err("the connection ended".into()),
        other => Err(format!("unexpected {other} (status=400 code=bad_request)")),
    })?;
    start(&mut rex, "session:1", "block:w", None, "t")?;
    assert_eq!(methods(&calls), ["block.method"]);
    Ok(())
}

#[test]
fn a_refused_start_closes_the_pane_it_created() -> Result<()> {
    let (mut rex, calls) = connect(|method, _| match method {
        "block.method" => Err("no such block (status=404 code=not_found)".into()),
        "session.close_window" => Ok(json!({})),
        other => Err(format!("unexpected {other} (status=400 code=bad_request)")),
    })?;
    let error = start(&mut rex, "session:1", "block:w", Some("window:w"), "t").unwrap_err();
    assert!(format!("{error:#}").contains("task t was registered"));
    assert_eq!(methods(&calls), ["block.method", "session.close_window"]);
    Ok(())
}
