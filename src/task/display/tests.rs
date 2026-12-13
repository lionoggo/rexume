use anyhow::Result;
use serde_json::{Value, json};

use super::show_due;
use crate::store::Store;
use crate::task::tests::fake_rex::{connect, methods};
use crate::task::tests::{PROMPT, record, task_world};

/// Task `t` failed as a detached run whose worker, `block:b`, is due to be shown; `t2`'s worker,
/// `block:c`, is too when `two` is set.
fn world(dir: &std::path::Path, two: bool) -> Result<Store> {
    let transcript = record(&[PROMPT])?;
    let store = task_world(dir, transcript.path(), Some("/result"))?;
    store.conn().execute_batch(
        "INSERT INTO live (instance_id, live_id, lineage) VALUES ('i1', 'block:b', 'b');
         INSERT INTO task_run (task_id, keep_on_failure, initial_placement, window_label,
           display_state)
           VALUES ('t', 1, 'detached', 'checks', 'needed');",
    )?;
    if two {
        store.conn().execute_batch(
            "INSERT INTO task (id, title, owner_runtime, owner_native_id, worker_lineage,
               keep_pane, created_at)
               VALUES ('t2', 'more', 'claude', 'owner', 'c', 0, 0);
             INSERT INTO live (instance_id, live_id, lineage) VALUES ('i1', 'block:c', 'c');
             INSERT INTO task_run (task_id, keep_on_failure, initial_placement, window_label,
               display_state)
               VALUES ('t2', 1, 'detached', 'more checks', 'needed');",
        )?;
    }
    Ok(store)
}

fn display(store: &Store, id: &str) -> Result<(String, Option<String>)> {
    Ok(store.conn().query_row(
        "SELECT display_state, display_note FROM task_run WHERE task_id = ?1",
        [id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?)
}

fn resolve(params: &Value) -> Value {
    let block = params["queries"][0].as_str().unwrap_or_default();
    json!({ "results": [{ "status": "resolved", "target": { "session_id": "session:1" },
        "block_id": block }] })
}

fn detached(worker: &str) -> Value {
    json!({ "blocks": [{ "block_id": worker, "label": "w", "placement": "detached" }] })
}

#[test]
fn a_refused_move_closes_its_placeholder_and_fails_the_display() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = world(dir.path(), false)?;
    let (mut rex, calls) = connect(|method, params| match method {
        "target.resolve" => Ok(resolve(params)),
        "session.list_blocks" => Ok(detached("block:b")),
        "session.new_window" => Ok(json!({ "window_id": "window:w", "block_ids": ["block:p"],
            "revision": 1 })),
        "session.move_block" => Err("too many blocks (status=409 code=conflict)".into()),
        "block.close" => Ok(json!({})),
        other => Err(format!("unexpected {other} (status=400 code=bad_request)")),
    })?;
    show_due(&mut rex, &mut store, "i1")?;
    let closed: Vec<Value> = calls
        .lock()
        .unwrap()
        .iter()
        .filter(|(m, _)| m == "block.close")
        .map(|(_, p)| p["block_id"].clone())
        .collect();
    assert_eq!(closed, [json!("block:p")]);
    let (state, note) = display(&store, "t")?;
    assert_eq!(state, "failed");
    assert!(note.unwrap_or_default().contains("conflict"));
    Ok(())
}

#[test]
fn an_unknown_display_stays_due_without_stopping_the_others() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = world(dir.path(), true)?;
    let (mut rex, calls) = connect(|method, params| match method {
        "target.resolve" => Ok(resolve(params)),
        "session.list_blocks" => Ok(json!({ "blocks": [
            { "block_id": "block:b", "label": "w", "placement": "detached" },
            { "block_id": "block:c", "label": "w", "placement": "detached" }
        ] })),
        "session.new_window" if params["idempotency_key"] == "rexume-task-display-t" => {
            Err("the connection ended".into())
        }
        "session.new_window" => Ok(json!({ "window_id": "window:w", "block_ids": ["block:p"],
            "revision": 1 })),
        "session.move_block" | "block.close" => Ok(json!({})),
        other => Err(format!("unexpected {other} (status=400 code=bad_request)")),
    })?;
    show_due(&mut rex, &mut store, "i1")?;
    let (state, note) = display(&store, "t")?;
    assert_eq!(
        (state.as_str(), note.as_deref()),
        ("creating", Some("the connection ended"))
    );
    assert_eq!(display(&store, "t2")?, ("shown".into(), None));
    assert!(methods(&calls).contains(&"session.move_block".to_owned()));
    Ok(())
}

#[test]
fn a_relabelled_placeholder_is_found_by_its_recorded_id() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = world(dir.path(), false)?;
    store.conn().execute_batch(
        "UPDATE task_run SET display_state = 'placing', display_window_id = 'window:w',
           display_placeholder = 'block:p' WHERE task_id = 't'",
    )?;
    let (mut rex, calls) = connect(|method, params| match method {
        "target.resolve" => Ok(resolve(params)),
        "session.list_blocks" => Ok(json!({ "blocks": [
            { "block_id": "block:b", "label": "w", "placement": "detached" },
            { "block_id": "block:p", "label": "zsh", "placement": "placed",
              "window_id": "window:w" }
        ] })),
        "session.move_block" | "block.close" => Ok(json!({})),
        other => Err(format!("unexpected {other} (status=400 code=bad_request)")),
    })?;
    show_due(&mut rex, &mut store, "i1")?;
    assert_eq!(display(&store, "t")?, ("shown".into(), None));
    assert_eq!(
        methods(&calls),
        [
            "target.resolve",
            "session.list_blocks",
            "session.move_block",
            "block.close"
        ]
    );
    Ok(())
}

/// `block:b` is closed, so Rex resolves only the placeholder, `block:p`.
fn resolve_placeholder_only(params: &Value) -> Value {
    if params["queries"][0] == "block:p" {
        resolve(params)
    } else {
        json!({ "results": [{ "status": "not_found" }] })
    }
}

fn placing(store: &Store) -> Result<()> {
    store.conn().execute_batch(
        "UPDATE task_run SET display_state = 'placing', display_window_id = 'window:w',
           display_placeholder = 'block:p' WHERE task_id = 't'",
    )?;
    Ok(())
}

#[test]
fn a_worker_closed_while_placing_closes_its_recorded_placeholder() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = world(dir.path(), false)?;
    placing(&store)?;
    let (mut rex, calls) = connect(|method, params| match method {
        "target.resolve" => Ok(resolve_placeholder_only(params)),
        "block.close" if params["block_id"] == "block:p" => Ok(json!({})),
        other => Err(format!("unexpected {other} (status=400 code=bad_request)")),
    })?;
    show_due(&mut rex, &mut store, "i1")?;
    assert_eq!(
        methods(&calls),
        ["target.resolve", "target.resolve", "block.close"]
    );
    assert_eq!(
        display(&store, "t")?,
        (
            "failed".into(),
            Some("the worker pane has no session".into())
        )
    );
    Ok(())
}

#[test]
fn an_unanswered_placeholder_close_keeps_the_display_due_until_it_is_settled() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = world(dir.path(), false)?;
    placing(&store)?;
    let (mut rex, _) = connect(|method, params| match method {
        "target.resolve" => Ok(resolve_placeholder_only(params)),
        "block.close" => Err("the connection ended".into()),
        other => Err(format!("unexpected {other} (status=400 code=bad_request)")),
    })?;
    show_due(&mut rex, &mut store, "i1")?;
    let (state, note) = display(&store, "t")?;
    assert_eq!(state, "placing");
    assert!(note.unwrap_or_default().contains("the connection ended"));

    // The close went through after all: the next pass finds the placeholder gone and closes nothing.
    let (mut rex, calls) = connect(|method, _| match method {
        "target.resolve" => Ok(json!({ "results": [{ "status": "not_found" }] })),
        other => Err(format!("unexpected {other} (status=400 code=bad_request)")),
    })?;
    show_due(&mut rex, &mut store, "i1")?;
    assert_eq!(methods(&calls), ["target.resolve", "target.resolve"]);
    assert_eq!(
        display(&store, "t")?,
        (
            "failed".into(),
            Some("the worker pane has no session".into())
        )
    );
    Ok(())
}

#[test]
fn an_unanswered_close_after_a_refused_move_keeps_the_display_due() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = world(dir.path(), false)?;
    let (mut rex, _) = connect(|method, params| match method {
        "target.resolve" => Ok(resolve(params)),
        "session.list_blocks" => Ok(detached("block:b")),
        "session.new_window" => Ok(json!({ "window_id": "window:w", "block_ids": ["block:p"],
            "revision": 1 })),
        "session.move_block" => Err("too many blocks (status=409 code=conflict)".into()),
        "block.close" => Err("the connection ended".into()),
        other => Err(format!("unexpected {other} (status=400 code=bad_request)")),
    })?;
    show_due(&mut rex, &mut store, "i1")?;
    let (state, note) = display(&store, "t")?;
    assert_eq!(state, "placing");
    let note = note.unwrap_or_default();
    assert!(
        note.contains("conflict") && note.contains("block:p"),
        "{note}"
    );
    Ok(())
}

#[test]
fn a_placeholder_whose_reply_was_lost_is_closed_when_the_worker_is_gone() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = world(dir.path(), false)?;
    store.conn().execute_batch(
        "UPDATE task_run SET display_state = 'creating', display_session = 'session:1';
         DELETE FROM live;",
    )?;
    let (mut rex, calls) = connect(|method, params| match method {
        "session.list_blocks" => Ok(json!({ "blocks": [
            { "block_id": "block:p", "label": "rexume display t", "placement": "placed" }
        ]})),
        "block.close" if params["block_id"] == "block:p" => Ok(json!({})),
        other => Err(format!("unexpected {other} (status=400 code=bad_request)")),
    })?;
    show_due(&mut rex, &mut store, "i1")?;
    assert_eq!(methods(&calls), ["session.list_blocks", "block.close"]);
    assert_eq!(display(&store, "t")?.0, "failed");
    Ok(())
}
