use anyhow::Result;
use rusqlite::params;
use serde_json::{Value, json};

use super::settle;
use crate::store::Store;
use crate::task::Interest;
use crate::task::tests::fake_rex::{Answer, Calls, connect, methods};

const NEW_BLOCK: &str = r#"{"session_id": "session:1", "idempotency_key": "rexume-task-run-l"}"#;

fn exited_pid() -> Result<i64> {
    let mut child = std::process::Command::new("true").spawn()?;
    let pid = i64::from(child.id());
    child.wait()?;
    Ok(pid)
}

fn launch(store: &Store, pid: i64, instance: &str, state: &str, block: Option<&str>) -> Result<()> {
    store.conn().execute(
        "INSERT INTO run_launch
           (id, client_pid, instance_id, session_id, method, params, state, block_id, created_at)
         VALUES ('l', ?1, ?2, 'session:1', 'session.new_block', ?3, ?4, ?5, 0)",
        params![pid, instance, NEW_BLOCK, state, block],
    )?;
    Ok(())
}

fn left(store: &Store) -> Result<Option<(String, Option<String>)>> {
    use rusqlite::OptionalExtension as _;
    Ok(store
        .conn()
        .query_row(
            "SELECT state, note FROM run_launch WHERE id = 'l'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?)
}

fn run(store: &mut Store, answer: Answer) -> Result<(Calls, Interest, bool)> {
    let (mut rex, calls) = connect(answer)?;
    let mut interest = Interest::default();
    let again = settle(&mut rex, store, "i1", &mut interest)?;
    Ok((calls, interest, again))
}

fn status(revision: i64) -> Value {
    json!({ "instance_id": "i1", "api_revision": revision })
}

#[test]
fn a_running_client_keeps_its_launch_and_wakes_the_daemon_when_it_exits() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    let me = i64::from(std::process::id());
    launch(&store, me, "i1", "created", Some("block:w"))?;
    let (calls, interest, again) = run(&mut store, |m, _| Err(format!("unexpected {m}")))?;
    assert!(methods(&calls).is_empty());
    assert!(interest.pids.contains(&me));
    assert!(!again);
    assert!(left(&store)?.is_some());
    Ok(())
}

#[test]
fn a_created_pane_its_dead_client_left_is_closed() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    launch(&store, exited_pid()?, "i1", "created", Some("block:w"))?;
    let (calls, _, again) = run(&mut store, |m, _| match m {
        "block.close" => Ok(json!({})),
        other => Err(format!("unexpected {other} (status=400 code=bad_request)")),
    })?;
    assert_eq!(methods(&calls), ["block.close"]);
    assert!(!again);
    assert_eq!(left(&store)?, None);
    Ok(())
}

#[test]
fn a_lost_reply_is_learned_through_its_key_and_the_pane_closed() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    launch(&store, exited_pid()?, "i1", "creating", None)?;
    let (calls, _, _) = run(&mut store, |m, p| match m {
        "server.status" => Ok(status(26)),
        "session.new_block" if p["idempotency_key"] == "rexume-task-run-l" => {
            Ok(json!({ "block_id": "block:w" }))
        }
        "block.close" if p["block_id"] == "block:w" => Ok(json!({})),
        other => Err(format!("unexpected {other} (status=400 code=bad_request)")),
    })?;
    assert_eq!(
        methods(&calls),
        ["server.status", "session.new_block", "block.close"]
    );
    assert_eq!(left(&store)?, None);
    Ok(())
}

#[test]
fn a_lost_reply_on_a_server_without_keys_is_left_unknown() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    launch(&store, exited_pid()?, "i1", "creating", None)?;
    let (calls, _, again) = run(&mut store, |m, _| match m {
        "server.status" => Ok(status(25)),
        other => Err(format!("unexpected {other} (status=400 code=bad_request)")),
    })?;
    assert_eq!(methods(&calls), ["server.status"]);
    assert!(!again);
    assert_eq!(
        left(&store)?.map(|(state, _)| state).as_deref(),
        Some("unknown")
    );
    Ok(())
}

#[test]
fn a_launch_on_an_earlier_server_is_left_unknown_without_a_call() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    launch(&store, exited_pid()?, "i0", "created", Some("block:w"))?;
    let (calls, _, _) = run(&mut store, |m, _| Err(format!("unexpected {m}")))?;
    assert!(methods(&calls).is_empty());
    assert_eq!(
        left(&store)?.map(|(state, _)| state).as_deref(),
        Some("unknown")
    );
    Ok(())
}

#[test]
fn a_close_without_an_answer_is_tried_again() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    launch(&store, exited_pid()?, "i1", "created", Some("block:w"))?;
    let (_, _, again) = run(&mut store, |_, _| Err("the connection ended".into()))?;
    assert!(again);
    assert_eq!(
        left(&store)?.map(|(state, _)| state).as_deref(),
        Some("created")
    );
    Ok(())
}
