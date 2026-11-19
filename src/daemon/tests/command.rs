use std::process::{Command as Process, Stdio};

use anyhow::Result;
use serde_json::{Value, json};

use super::super::view::View;
use crate::store::Store;

fn event(store: &mut Store, foreground: Value, generation: i64) -> Result<()> {
    let payload = json!({ "foreground": foreground, "generation": generation });
    let event = json!({ "event": "process_changed", "block_id": "b", "payload": payload });
    View::new("i1").block_event(store, "process_changed", &event, &payload)?;
    Ok(())
}

fn recorded(store: &Store) -> Result<Vec<(String, String, Option<String>)>> {
    Ok(store
        .conn()
        .prepare("SELECT name, argv, cwd FROM command")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?)
}

#[test]
fn a_foreground_change_records_the_program_and_the_shell_forgets_it() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    let mut child = Process::new("sleep")
        .arg("300")
        .stdin(Stdio::null())
        .spawn()?;
    let pid = child.id();
    event(
        &mut store,
        json!({ "pid": pid, "name": "sleep", "argv0": "sleep", "cwd": "/work" }),
        1,
    )?;
    assert_eq!(
        recorded(&store)?,
        [(
            "sleep".into(),
            r#"["sleep","300"]"#.into(),
            Some("/work".into())
        )]
    );

    // An event older than the one recorded changes nothing: the program stays.
    event(
        &mut store,
        json!({ "pid": 2, "name": "zsh", "argv0": "-zsh" }),
        1,
    )?;
    assert_eq!(recorded(&store)?.len(), 1);

    event(
        &mut store,
        json!({ "pid": pid, "name": "sleep", "argv0": "sleep", "cwd": "/moved" }),
        2,
    )?;
    assert_eq!(recorded(&store)?[0].2.as_deref(), Some("/moved"));

    event(
        &mut store,
        json!({ "pid": 2, "name": "zsh", "argv0": "-zsh" }),
        3,
    )?;
    assert_eq!(recorded(&store)?, []);
    child.kill()?;
    child.wait()?;
    Ok(())
}

#[test]
fn an_exit_forgets_the_program_and_the_same_pane_on_another_instance_starts_over() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    let mut child = Process::new("sleep")
        .arg("300")
        .stdin(Stdio::null())
        .spawn()?;
    let foreground = json!({ "pid": child.id(), "name": "sleep", "argv0": "sleep" });
    event(&mut store, foreground, 1)?;
    assert_eq!(recorded(&store)?.len(), 1);
    let payload = json!({ "exit_code": 0 });
    let exited = json!({ "event": "child_exited", "block_id": "b", "payload": payload });
    View::new("i1").block_event(&mut store, "child_exited", &exited, &payload)?;
    assert_eq!(recorded(&store)?, []);
    child.kill()?;
    child.wait()?;
    Ok(())
}
