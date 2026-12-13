use anyhow::Result;
use rusqlite::Connection;

use super::{definitions, fresh};
use crate::store::Store;

#[test]
fn open_upgrades_a_version_15_run_as_already_visible() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let conn = Connection::open(dir.path().join("state.db"))?;
    conn.execute_batch(include_str!("../../../../tests/fixtures/schema-v15.sql"))?;
    conn.execute_batch(
        "INSERT INTO conversation (runtime, native_id, resumable, reported_at)
         VALUES ('claude', 'owner', 1, 0);
         INSERT INTO task
           (id, title, owner_runtime, owner_native_id, worker_lineage, keep_pane, created_at)
         VALUES ('t', 'old run', 'claude', 'owner', 'worker', 0, 1);
         INSERT INTO task_run (task_id, keep_on_failure) VALUES ('t', 1);",
    )?;
    drop(conn);

    let store = Store::open(dir.path())?;
    assert_eq!(definitions(store.conn())?, fresh()?);
    let run: (i64, String, String, String, Option<String>, Option<String>) =
        store.conn().query_row(
            "SELECT keep_on_failure, initial_placement, window_label, display_state,
               display_window_id, display_placeholder
             FROM task_run WHERE task_id = 't'",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )?;
    assert_eq!(
        run,
        (
            1,
            "visible".into(),
            String::new(),
            "shown".into(),
            None,
            None
        )
    );
    Ok(())
}

#[test]
fn open_upgrades_a_version_14_database_whose_tasks_keep_explicit_release() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let conn = Connection::open(dir.path().join("state.db"))?;
    conn.execute_batch(include_str!("../../../../tests/fixtures/schema-v14.sql"))?;
    conn.execute_batch(
        "INSERT INTO conversation (runtime, native_id, resumable, reported_at)
         VALUES ('claude', 'owner', 1, 0);
         INSERT INTO task
           (id, title, owner_runtime, owner_native_id, worker_lineage, keep_pane, created_at)
         VALUES ('t', 'old task', 'claude', 'owner', 'worker', 0, 1);",
    )?;
    drop(conn);

    let store = Store::open(dir.path())?;
    assert_eq!(definitions(store.conn())?, fresh()?);
    let (tasks, runs): (i64, i64) = store.conn().query_row(
        "SELECT (SELECT count(*) FROM task), (SELECT count(*) FROM task_run)",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    assert_eq!((tasks, runs), (1, 0));
    Ok(())
}
