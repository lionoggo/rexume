use serde_json::{Value, json};

use super::*;

const ARGV: &str = r#"["nvim","main.rs","a b"]"#;

fn shell(shell: &str, cwd: Option<&Path>) -> Value {
    json!({ "foreground": { "pid": 2, "argv0": shell, "name": "zsh",
        "cwd": cwd.map(|dir| dir.to_string_lossy().into_owned()) }, "ancestors": ["login"] })
}

/// A pane `a` that ran `nvim` in the work directory on `i1`; the server restarted as `i2`.
fn world(dir: &Path, cwd: &Path, process: Value) -> Result<(Store, Arc<Mutex<Server>>, Rex)> {
    let store = Store::open(dir)?;
    store.conn().execute_batch(
        "INSERT INTO epoch (id, instance_id, started_at, ended_at, end_reason)
           VALUES (1, 'i1', 0, 1, 'server_gone');
         INSERT INTO epoch (id, instance_id, started_at) VALUES (2, 'i2', 2);
         INSERT INTO block (lineage, instance_id, fg_pid) VALUES ('a', 'i1', 10);",
    )?;
    store.conn().execute(
        "INSERT INTO command (block_lineage, instance_id, pid, name, argv, cwd)
           VALUES ('a', 'i1', 10, 'nvim', ?1, ?2)",
        params![ARGV, cwd.to_string_lossy()],
    )?;
    let server = Arc::new(Mutex::new(Server {
        process: HashMap::from([("a".to_owned(), process)]),
        ..Server::default()
    }));
    let rex = connect(&server)?;
    Ok((store, server, rex))
}

fn command_restore_of(store: &Store) -> Result<(String, Option<String>)> {
    Ok(store.conn().query_row(
        "SELECT state, note FROM command_restore WHERE block_lineage = 'a'",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?)
}

fn written(server: &Arc<Mutex<Server>>) -> Vec<String> {
    server
        .lock()
        .unwrap()
        .written
        .iter()
        .map(|(_, data)| data.clone())
        .collect()
}

#[test]
fn the_line_is_typed_once_with_no_return_and_changes_directory_first() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let work = tempfile::tempdir()?;
    let (mut store, server, mut rex) = world(dir.path(), work.path(), shell("-zsh", None))?;
    let mut restorer = new_restorer();
    restorer.start(&mut rex, &mut store, "i2")?;
    assert_eq!(command_restore_of(&store)?.0, "planned");
    restorer.reconcile(&mut rex, &mut store, "i2");
    assert_eq!(command_restore_of(&store)?, ("typed".into(), None));
    let cd = format!("cd {} && nvim main.rs 'a b'", work.path().display());
    assert_eq!(written(&server), [format!("\u{5}\u{15}{cd}")]);
    assert!(!written(&server)[0].contains(['\r', '\n']));

    restorer.reconcile(&mut rex, &mut store, "i2");
    let mut again = new_restorer();
    again.start(&mut rex, &mut store, "i2")?;
    again.reconcile(&mut rex, &mut store, "i2");
    assert_eq!(written(&server).len(), 1);
    let typed_at: Option<i64> =
        store
            .conn()
            .query_row("SELECT typed_at FROM command_restore", [], |row| row.get(0))?;
    assert!(typed_at.is_some());
    Ok(())
}

#[test]
fn no_directory_change_when_the_shell_starts_there_or_the_directory_is_gone() -> Result<()> {
    let work = tempfile::tempdir()?;
    let dir = tempfile::tempdir()?;
    let (mut store, server, mut rex) =
        world(dir.path(), work.path(), shell("-zsh", Some(work.path())))?;
    let mut restorer = new_restorer();
    restorer.start(&mut rex, &mut store, "i2")?;
    restorer.reconcile(&mut rex, &mut store, "i2");
    assert_eq!(written(&server), ["\u{5}\u{15}nvim main.rs 'a b'"]);

    let dir = tempfile::tempdir()?;
    let gone = work.path().join("deleted");
    let (mut store, server, mut rex) = world(dir.path(), &gone, shell("-zsh", None))?;
    let mut restorer = new_restorer();
    restorer.start(&mut rex, &mut store, "i2")?;
    restorer.reconcile(&mut rex, &mut store, "i2");
    assert_eq!(written(&server), ["\u{5}\u{15}nvim main.rs 'a b'"]);
    Ok(())
}

#[test]
fn fish_gets_its_own_quoting_and_another_shell_gets_nothing() -> Result<()> {
    let work = tempfile::tempdir()?;
    for (name, expected) in [
        ("-fish", Some("\u{5}\u{15}nvim main.rs 'a b'")),
        ("-nu", None),
    ] {
        let dir = tempfile::tempdir()?;
        let (mut store, server, mut rex) =
            world(dir.path(), work.path(), shell(name, Some(work.path())))?;
        let mut restorer = new_restorer();
        restorer.start(&mut rex, &mut store, "i2")?;
        restorer.reconcile(&mut rex, &mut store, "i2");
        assert_eq!(
            written(&server),
            expected.map(str::to_owned).into_iter().collect::<Vec<_>>(),
            "{name}"
        );
        if expected.is_none() {
            let (state, note) = command_restore_of(&store)?;
            assert_eq!(state, "skipped");
            assert!(note.unwrap().contains("zsh, bash, and fish"));
        }
    }
    Ok(())
}

#[test]
fn a_pane_in_use_waits_then_is_left_alone() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let work = tempfile::tempdir()?;
    let (mut store, server, mut rex) =
        world(dir.path(), work.path(), serde_json::from_str(STARTUP)?)?;
    let mut restorer = new_restorer();
    restorer.start(&mut rex, &mut store, "i2")?;
    restorer.reconcile(&mut rex, &mut store, "i2");
    assert_eq!(
        command_restore_of(&store)?,
        ("planned".into(), Some("sleep runs in the pane".into()))
    );
    assert!(restorer.deadline().is_some());
    store.conn().execute(
        "UPDATE command_restore SET created_at = created_at - ?1",
        params![millis(PANE_WAIT)],
    )?;
    restorer.reconcile(&mut rex, &mut store, "i2");
    assert_eq!(command_restore_of(&store)?.0, "skipped");
    assert!(written(&server).is_empty());
    Ok(())
}

#[test]
fn a_closed_pane_and_a_refused_write_leave_the_shell() -> Result<()> {
    let work = tempfile::tempdir()?;
    let dir = tempfile::tempdir()?;
    let (mut store, server, mut rex) = world(dir.path(), work.path(), shell("-zsh", None))?;
    let mut restorer = new_restorer();
    restorer.start(&mut rex, &mut store, "i2")?;
    server.lock().unwrap().closed.push("a".into());
    restorer.reconcile(&mut rex, &mut store, "i2");
    assert_eq!(
        command_restore_of(&store)?,
        ("skipped".into(), Some("the pane closed".into()))
    );

    let dir = tempfile::tempdir()?;
    let (mut store, server, mut rex) = world(dir.path(), work.path(), shell("-zsh", None))?;
    server.lock().unwrap().refuse_write = Some("refused (status=500 code=internal)");
    let mut restorer = new_restorer();
    restorer.start(&mut rex, &mut store, "i2")?;
    restorer.reconcile(&mut rex, &mut store, "i2");
    let (state, note) = command_restore_of(&store)?;
    assert_eq!(state, "failed");
    assert!(note.is_some());
    restorer.reconcile(&mut rex, &mut store, "i2");
    assert!(written(&server).is_empty());
    Ok(())
}

#[test]
fn excluding_a_program_skips_its_planned_line() -> Result<()> {
    let work = tempfile::tempdir()?;
    let dir = tempfile::tempdir()?;
    let (mut store, server, mut rex) = world(dir.path(), work.path(), shell("-zsh", None))?;
    let mut restorer = new_restorer();
    restorer.start(&mut rex, &mut store, "i2")?;
    let tx = store.write()?;
    crate::commands::config::ignore(&tx, "nvim")?;
    tx.commit()?;
    restorer.reconcile(&mut rex, &mut store, "i2");
    assert_eq!(command_restore_of(&store)?.0, "skipped");
    assert!(written(&server).is_empty());
    Ok(())
}
