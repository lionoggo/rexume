use rusqlite::params;

use super::*;

fn world() -> Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    store.conn().execute_batch(
        "INSERT INTO command (block_lineage, instance_id, pid, name, argv, cwd) VALUES
           ('a', 'i1', 10, 'nvim', '[\"nvim\",\"--token\",\"SECRET\"]', '/work'),
           ('b', 'i1', 11, 'ssh', '[\"ssh\",\"host\"]', NULL);",
    )?;
    Ok((dir, store))
}

fn names(store: &Store) -> Result<Vec<String>> {
    Ok(store
        .conn()
        .prepare("SELECT name FROM command ORDER BY name")?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

fn planned(store: &Store, name: &str) -> Result<()> {
    store.conn().execute(
        "INSERT INTO command_restore (id, instance_id, block_lineage, name, argv, state, created_at)
         VALUES (?1, 'i2', ?1, ?2, '[]', 'planned', 0)",
        params![format!("p-{name}"), name],
    )?;
    Ok(())
}

fn state_of(store: &Store, name: &str) -> Result<(String, Option<String>)> {
    Ok(store.conn().query_row(
        "SELECT state, note FROM command_restore WHERE name = ?1",
        params![name],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?)
}

#[test]
fn list_shows_names_and_directories_and_never_a_command_line() -> Result<()> {
    let (dir, _store) = world()?;
    let shown = show(dir.path())?;
    assert_eq!(shown["enabled"], true);
    assert_eq!(shown["ignored"], json!([]));
    assert_eq!(
        shown["commands"],
        json!([
            { "pane": "a", "name": "nvim", "cwd": "/work" },
            { "pane": "b", "name": "ssh", "cwd": null },
        ])
    );
    assert!(!shown.to_string().contains("SECRET"));
    Ok(())
}

#[test]
fn excluding_forgets_the_recorded_line_and_skips_a_planned_one() -> Result<()> {
    let (dir, store) = world()?;
    planned(&store, "nvim")?;
    planned(&store, "ssh")?;
    let shown = ignore(dir.path(), "nvim")?;
    assert_eq!(shown["ignored"], json!(["nvim"]));
    assert_eq!(names(&store)?, ["ssh"]);
    assert_eq!(
        state_of(&store, "nvim")?,
        ("skipped".into(), Some("the program is ignored".into()))
    );
    assert_eq!(state_of(&store, "ssh")?.0, "planned");
    ignore(dir.path(), "nvim")?;
    assert_eq!(unignore(dir.path(), "nvim")?["ignored"], json!([]));
    unignore(dir.path(), "nvim")?;
    Ok(())
}

#[test]
fn a_name_is_a_file_name_not_a_path_or_text_with_control_characters() -> Result<()> {
    let (dir, _store) = world()?;
    for bad in ["", "/usr/bin/ssh", "a/b", "a\nb"] {
        let error = ignore(dir.path(), bad).unwrap_err().to_string();
        assert!(error.contains("file name"), "{bad:?}: {error}");
        assert!(unignore(dir.path(), bad).is_err());
    }
    assert_eq!(show(dir.path())?["ignored"], json!([]));
    Ok(())
}

#[test]
fn off_forgets_what_was_recorded_and_on_is_the_default() -> Result<()> {
    let (dir, store) = world()?;
    planned(&store, "nvim")?;
    let shown = set_enabled(dir.path(), false)?;
    assert_eq!(
        (shown["enabled"].clone(), shown["commands"].clone()),
        (json!(false), json!([]))
    );
    assert_eq!(
        state_of(&store, "nvim")?,
        ("skipped".into(), Some("command restore is off".into()))
    );
    set_enabled(dir.path(), false)?;
    assert_eq!(set_enabled(dir.path(), true)?["enabled"], true);
    let rows: i64 = store
        .conn()
        .query_row("SELECT COUNT(*) FROM command_setting", [], |row| row.get(0))?;
    assert_eq!(rows, 0);
    Ok(())
}

#[test]
fn the_interactive_form_reads_one_command_a_line() -> Result<()> {
    let (dir, store) = world()?;
    let mut out = Vec::new();
    let input = b"1\ni ssh\nu nvim\n9\nwhat now\ni\n\nnever read\n";
    interactive(dir.path(), &input[..], &mut out)?;
    let screen = String::from_utf8(out)?;
    assert!(screen.contains("Programs recorded in panes now (arguments are not shown)"));
    assert!(screen.contains("   1  nvim  /work"));
    assert!(!screen.contains("SECRET"));
    assert!(screen.contains("`9` names no program"));
    assert!(screen.contains("`what now` is not a command"));
    assert!(screen.contains("`i` names no program"));
    assert_eq!(names(&store)?, Vec::<String>::new());
    assert_eq!(show(dir.path())?["ignored"], json!(["ssh"]));
    Ok(())
}

#[test]
fn the_interactive_form_ends_with_its_input() -> Result<()> {
    let (dir, store) = world()?;
    let mut out = Vec::new();
    interactive(dir.path(), &b"q\n"[..], &mut out)?;
    interactive(dir.path(), &b""[..], &mut out)?;
    assert_eq!(names(&store)?, ["nvim", "ssh"]);
    Ok(())
}
