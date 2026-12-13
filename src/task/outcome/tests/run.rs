use anyhow::Result;

use crate::store::Store;
use crate::task::tests::{PROMPT, record, task_world};

fn finish_run(store: &mut Store, state: &str) -> Result<()> {
    let tx = store.write()?;
    let done = (state == "completed").then(|| crate::task::outcome::Finished {
        result: "done".into(),
        reference: "/result".into(),
    });
    crate::task::outcome::end(&tx, "t", 1, state, done, Some("test outcome"))?;
    if state != "abandoned" {
        crate::task::outcome::settle_run(&tx, "t", state)?;
    }
    tx.commit()?;
    Ok(())
}

fn run_state(store: &Store) -> Result<(String, bool)> {
    Ok(store.conn().query_row(
        "SELECT r.display_state, t.released_at IS NOT NULL
         FROM task_run r JOIN task t ON t.id = r.task_id WHERE r.task_id = 't'",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?)
}

#[test]
fn a_failed_detached_run_is_marked_for_display() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let transcript = record(&[PROMPT])?;
    let mut store = task_world(dir.path(), transcript.path(), Some("/result"))?;
    store.conn().execute_batch(
        "INSERT INTO task_run
           (task_id, keep_on_failure, initial_placement, window_label, display_state)
         VALUES ('t', 1, 'detached', 'verify', 'hidden')",
    )?;
    finish_run(&mut store, "failed")?;
    assert_eq!(run_state(&store)?, ("needed".into(), false));
    Ok(())
}

#[test]
fn a_failed_visible_run_stays_visible() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let transcript = record(&[PROMPT])?;
    let mut store = task_world(dir.path(), transcript.path(), Some("/result"))?;
    store.conn().execute_batch(
        "INSERT INTO task_run
           (task_id, keep_on_failure, initial_placement, window_label, display_state)
         VALUES ('t', 1, 'visible', 'verify', 'shown')",
    )?;
    finish_run(&mut store, "failed")?;
    assert_eq!(run_state(&store)?, ("shown".into(), false));
    Ok(())
}

#[test]
fn a_successful_detached_run_is_released_without_display() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let transcript = record(&[PROMPT])?;
    let mut store = task_world(dir.path(), transcript.path(), Some("/result"))?;
    store.conn().execute_batch(
        "INSERT INTO task_run
           (task_id, keep_on_failure, initial_placement, window_label, display_state)
         VALUES ('t', 1, 'detached', 'verify', 'hidden')",
    )?;
    finish_run(&mut store, "completed")?;
    assert_eq!(run_state(&store)?, ("hidden".into(), true));
    let notice: String = store.conn().query_row(
        "SELECT state FROM notice WHERE task_id = 't' AND kind = 'finished'",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(notice, "pending", "the owner still hears of the run");
    Ok(())
}

#[test]
fn an_abandoned_run_is_neither_released_nor_shown() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let transcript = record(&[PROMPT])?;
    let mut store = task_world(dir.path(), transcript.path(), Some("/result"))?;
    store.conn().execute_batch(
        "INSERT INTO task_run
           (task_id, keep_on_failure, initial_placement, window_label, display_state)
         VALUES ('t', 1, 'detached', 'verify', 'hidden')",
    )?;
    finish_run(&mut store, "abandoned")?;
    assert_eq!(run_state(&store)?, ("hidden".into(), false));
    Ok(())
}
