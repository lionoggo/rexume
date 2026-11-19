use super::*;

/// A pane `b` of the earlier instance `i1` that had `nvim` in the foreground as process 10.
fn world(dir: &Path) -> Result<Store> {
    let store = Store::open(dir)?;
    store.conn().execute_batch(
        "INSERT INTO epoch (id, instance_id, started_at) VALUES (1, 'i1', 0);
         INSERT INTO block (lineage, instance_id, fg_pid) VALUES ('b', 'i1', 10);
         INSERT INTO command (block_lineage, instance_id, pid, name, argv, cwd)
           VALUES ('b', 'i1', 10, 'nvim', '[\"nvim\",\"main.rs\"]', '/work');",
    )?;
    Ok(store)
}

type Line = (String, String, String, Option<String>, String);

fn command_restores(store: &Store) -> Result<Vec<Line>> {
    Ok(store
        .conn()
        .prepare(
            "SELECT block_lineage, name, argv, cwd, state FROM command_restore ORDER BY block_lineage",
        )?
        .query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        })?
        .collect::<rusqlite::Result<_>>()?)
}

fn row(argv: &str) -> Line {
    (
        "b".into(),
        "nvim".into(),
        argv.into(),
        Some("/work".into()),
        "planned".into(),
    )
}

#[test]
fn a_program_in_the_foreground_comes_back_as_a_line_once() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = world(dir.path())?;
    assert_eq!(plan(&mut store, "i2", "b", Some("work"))?, None);
    assert_eq!(command_restores(&store)?, [row(r#"["nvim","main.rs"]"#)]);
    let label: Option<String> =
        store
            .conn()
            .query_row("SELECT session_label FROM command_restore", [], |r| {
                r.get(0)
            })?;
    assert_eq!(label.as_deref(), Some("work"));
    assert_eq!(plan(&mut store, "i2", "b", Some("work"))?, None);
    assert_eq!(command_restores(&store)?.len(), 1);
    let restores: i64 = store
        .conn()
        .query_row("SELECT COUNT(*) FROM restore", [], |r| r.get(0))?;
    assert_eq!(restores, 0);
    Ok(())
}

#[test]
fn only_a_program_still_in_the_foreground_of_an_unexited_pane_comes_back() -> Result<()> {
    for (change, why) in [
        (
            "UPDATE block SET fg_pid = 11",
            "another process is the foreground",
        ),
        ("UPDATE block SET fg_pid = NULL", "no foreground"),
        (
            "UPDATE block SET last_exit = 0",
            "the pane's program exited",
        ),
        (
            "UPDATE block SET instance_id = 'i2'",
            "the pane is already on this instance",
        ),
        (
            "UPDATE command SET instance_id = 'i0'",
            "the row is from another instance",
        ),
        ("DELETE FROM command", "no program was recorded"),
    ] {
        let dir = tempfile::tempdir()?;
        let mut store = world(dir.path())?;
        store.conn().execute_batch(change)?;
        plan(&mut store, "i2", "b", None)?;
        assert_eq!(command_restores(&store)?, [], "{why}");
    }
    Ok(())
}

#[test]
fn an_agent_as_the_foreground_program_is_not_typed_but_one_that_left_is_passed() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = world(dir.path())?;
    store.conn().execute_batch(
        "INSERT INTO conversation (runtime, native_id, resumable, reported_at)
           VALUES ('codex', 'c', 0, 0);
         INSERT INTO occupant (block_lineage, runtime, native_id, pid, keeps_session_env, reported_at)
           VALUES ('b', 'codex', 'c', 10, 0, 0);",
    )?;
    plan(&mut store, "i2", "b", None)?;
    assert_eq!(command_restores(&store)?, []);

    let dir = tempfile::tempdir()?;
    let mut store = world(dir.path())?;
    store.conn().execute_batch(
        "INSERT INTO conversation (runtime, native_id, resumable, reported_at)
           VALUES ('codex', 'c', 1, 0);
         INSERT INTO occupant (block_lineage, runtime, native_id, pid, keeps_session_env, reported_at)
           VALUES ('b', 'codex', 'c', 99, 0, 0);",
    )?;
    plan(&mut store, "i2", "b", None)?;
    assert_eq!(command_restores(&store)?, [row(r#"["nvim","main.rs"]"#)]);
    Ok(())
}

#[test]
fn an_agents_own_program_never_comes_back_as_a_line() -> Result<()> {
    for name in ["claude", "codex", "pi", "omp"] {
        let dir = tempfile::tempdir()?;
        let mut store = world(dir.path())?;
        store
            .conn()
            .execute("UPDATE command SET name = ?1", params![name])?;
        plan(&mut store, "i2", "b", None)?;
        assert_eq!(command_restores(&store)?, [], "{name}");
    }
    Ok(())
}
