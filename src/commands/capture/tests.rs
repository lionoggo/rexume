use std::process::{Child, Command as Process, Stdio};

use serde_json::json;

use super::*;
use crate::store::{Store, ensure_lineage};

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.kill().ok();
        self.0.wait().ok();
    }
}

fn run(args: &[&str]) -> Running {
    Running(
        Process::new(args[0])
            .args(&args[1..])
            .stdin(Stdio::null())
            .spawn()
            .expect("the program starts"),
    )
}

fn foreground(pid: u32, name: &str, cwd: Option<&str>) -> Value {
    json!({ "pid": pid, "name": name, "argv0": name, "cwd": cwd })
}

fn world() -> Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    let tx = store.write()?;
    ensure_lineage(&tx, "i1", "b")?;
    tx.commit()?;
    Ok((dir, store))
}

fn commands(store: &Store) -> Result<Vec<(String, String, Option<String>)>> {
    Ok(store
        .conn()
        .prepare("SELECT name, argv, cwd FROM command")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?)
}

fn commit(store: &mut Store, capture: &Capture) -> Result<()> {
    let tx = store.write()?;
    apply(&tx, "i1", "b", capture)?;
    tx.commit()?;
    Ok(())
}

#[test]
fn a_running_program_is_recorded_by_its_arguments_and_directory() -> Result<()> {
    let (_dir, mut store) = world()?;
    let child = run(&["sleep", "300"]);
    let pid = child.0.id();
    let capture = read(
        store.conn(),
        "i1",
        "b",
        Some(&foreground(pid, "sleep", Some("/work"))),
    )?;
    assert_eq!(
        capture,
        Capture::Set(Command {
            pid: i64::from(pid),
            name: "sleep".into(),
            argv: vec!["sleep".into(), "300".into()],
            cwd: Some("/work".into()),
        })
    );
    commit(&mut store, &capture)?;
    assert_eq!(
        commands(&store)?,
        [(
            "sleep".into(),
            r#"["sleep","300"]"#.into(),
            Some("/work".into())
        )]
    );

    // Rex reports the same process again when it changes directory: the arguments are not read
    // again, and a report without a directory keeps the one known.
    let moved = read(
        store.conn(),
        "i1",
        "b",
        Some(&foreground(pid, "sleep", Some("/elsewhere"))),
    )?;
    assert_eq!(
        moved,
        Capture::Cwd {
            pid: i64::from(pid),
            cwd: Some("/elsewhere".into())
        }
    );
    commit(&mut store, &moved)?;
    commit(
        &mut store,
        &Capture::Cwd {
            pid: i64::from(pid),
            cwd: None,
        },
    )?;
    assert_eq!(commands(&store)?[0].2.as_deref(), Some("/elsewhere"));
    commit(
        &mut store,
        &Capture::Cwd {
            pid: 1,
            cwd: Some("/other".into()),
        },
    )?;
    assert_eq!(commands(&store)?[0].2.as_deref(), Some("/elsewhere"));

    commit(&mut store, &Capture::Clear)?;
    assert_eq!(commands(&store)?, []);
    Ok(())
}

#[test]
fn a_shell_nothing_and_a_gone_process_record_nothing() -> Result<()> {
    let (_dir, store) = world()?;
    let child = run(&["sleep", "300"]);
    let pid = child.0.id();
    for foreground in [
        None,
        Some(Value::Null),
        Some(json!({ "name": "sleep" })),
        Some(foreground(pid, "-zsh", None)),
        Some(foreground(pid, "bash", None)),
        Some(foreground(pid, "rexume", None)),
        Some(foreground(pid, "/bin/zsh", None)),
    ] {
        assert_eq!(
            read(store.conn(), "i1", "b", foreground.as_ref())?,
            Capture::Clear,
            "{foreground:?}"
        );
    }
    let mut gone = Process::new("true").spawn()?;
    gone.wait()?;
    let gone_pid = gone.id();
    assert_eq!(
        read(
            store.conn(),
            "i1",
            "b",
            Some(&foreground(gone_pid, "true", None))
        )?,
        Capture::Clear
    );
    Ok(())
}

#[test]
fn an_ignored_program_and_the_off_switch_read_no_arguments() -> Result<()> {
    let (_dir, mut store) = world()?;
    let child = run(&["sleep", "300"]);
    let seen = foreground(child.0.id(), "sleep", None);
    let tx = store.write()?;
    config::ignore(&tx, "sleep")?;
    tx.commit()?;
    assert_eq!(read(store.conn(), "i1", "b", Some(&seen))?, Capture::Clear);
    let tx = store.write()?;
    assert!(config::unignore(&tx, "sleep")?);
    tx.commit()?;
    assert!(matches!(
        read(store.conn(), "i1", "b", Some(&seen))?,
        Capture::Set(_)
    ));
    let tx = store.write()?;
    config::set_enabled(&tx, false)?;
    tx.commit()?;
    assert_eq!(read(store.conn(), "i1", "b", Some(&seen))?, Capture::Clear);
    Ok(())
}

#[test]
fn a_command_line_that_is_not_text_or_too_long_is_not_recorded() -> Result<()> {
    let (_dir, store) = world()?;
    let long = "x".repeat(LIMIT);
    for args in [
        vec!["sh", "-c", "sleep 300; true", "sh", "a\nb"],
        vec!["sh", "-c", "sleep 300; true", "sh", "a\u{1b}[2J"],
        vec!["sh", "-c", "sleep 300; true", "sh", &long],
    ] {
        let child = run(&args);
        let seen = foreground(child.0.id(), "tool", None);
        assert_eq!(
            read(store.conn(), "i1", "b", Some(&seen))?,
            Capture::Clear,
            "{args:?}"
        );
    }
    assert!(recordable(&["sleep".into(), "1".into()]));
    assert!(!recordable(&[]));
    assert!(!recordable(&[String::new()]));
    Ok(())
}

#[test]
fn a_rewritten_process_title_is_not_a_program() -> Result<()> {
    assert!(title_rewritten("npm run dev --port 5180"));
    assert!(title_rewritten("node /x/y.js arg"));
    assert!(!title_rewritten("npm"));
    assert!(!title_rewritten("/bin/sh"));
    let dir = tempfile::tempdir()?;
    let spaced = dir.path().join("my app");
    std::fs::write(&spaced, "")?;
    assert!(!title_rewritten(&spaced.to_string_lossy()));
    Ok(())
}

#[test]
fn an_agent_runtimes_program_is_not_recorded() {
    for name in ["claude", "codex", "pi", "omp"] {
        assert!(is_agent(name), "{name}");
    }
    assert!(!is_agent("nvim"));
}
