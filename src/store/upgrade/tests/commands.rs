use anyhow::Result;
use rusqlite::Connection;

use super::{definitions, fresh};
use crate::store::{SCHEMA_VERSION, Store};

#[test]
fn open_upgrades_a_version_10_database_in_place_and_keeps_its_rows() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let conn = Connection::open(dir.path().join("state.db"))?;
    conn.execute_batch(include_str!("../../../../tests/fixtures/schema-v10.sql"))?;
    conn.execute_batch(
        "INSERT INTO store (id, source_id) VALUES (1, 'source');
         INSERT INTO epoch (id, instance_id, started_at, ended_at, end_reason)
           VALUES (3, 'i1', 1, 2, 'server_gone');
         INSERT INTO block (lineage, instance_id, fg_pid, fg_generation, fg_changes)
           VALUES ('b', 'i1', 10, 4, 2);
         INSERT INTO conversation (runtime, native_id, resumable, reported_at)
           VALUES ('claude', 'owner', 1, 0);
         INSERT INTO task (id, title, owner_runtime, owner_native_id, worker_lineage, keep_pane,
           created_at) VALUES ('t', 'x', 'claude', 'owner', 'b', 0, 0);
         INSERT INTO task_round (task_id, round, state, finished_fg_changes, created_at)
           VALUES ('t', 1, 'running', 2, 0);",
    )?;
    drop(conn);
    let store = Store::open(dir.path())?;
    assert_eq!(definitions(store.conn())?, fresh()?);
    let version: i64 = store
        .conn()
        .pragma_query_value(None, "user_version", |row| row.get(0))?;
    assert_eq!(version, SCHEMA_VERSION);
    let count =
        |sql: &str| -> Result<i64> { Ok(store.conn().query_row(sql, [], |row| row.get(0))?) };
    assert_eq!(
        count(
            "SELECT (SELECT COUNT(*) FROM epoch WHERE id = 3) + (SELECT COUNT(*) FROM task)
               + (SELECT COUNT(*) FROM task_round WHERE finished_fg_changes = 2)
               + (SELECT COUNT(*) FROM block WHERE fg_generation = 4)"
        )?,
        4
    );
    let source: String = store
        .conn()
        .query_row("SELECT source_id FROM store", [], |row| row.get(0))?;
    assert_eq!(source, "source");
    assert_eq!(
        count(
            "SELECT (SELECT COUNT(*) FROM command) + (SELECT COUNT(*) FROM command_restore)
               + (SELECT COUNT(*) FROM command_ignore) + (SELECT COUNT(*) FROM command_setting)"
        )?,
        0
    );
    Ok(())
}
