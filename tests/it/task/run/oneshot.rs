use super::*;

mod detached;

#[test]
#[ignore = "needs a Rex server"]
fn task_run_labels_its_tab_collects_output_and_releases_its_pane() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    let server = Server::start(dir.path(), None);
    let _daemon = Daemon::start(&server, &state);
    wait_until("the daemon's first epoch", WAIT, || {
        query::<i64>(&state, "SELECT id FROM epoch")
    });
    let (session, owner, _) = owner_and_run(&server, &state, dir.path(), "sleep 600");
    let ran = task(
        &server,
        &state,
        &owner,
        &[
            "run",
            "--title",
            "run the checks",
            "--visible",
            "--window-label",
            "project checks",
            "--",
            "/bin/sh",
            "-c",
            "printf Executed.",
        ],
    );
    assert_eq!(
        (
            ran["task"]["state"].as_str(),
            ran["task"]["result"].as_str(),
            ran["output"].as_str(),
            ran["placement"].as_str(),
            ran["window_label"].as_str(),
        ),
        (
            Some("completed"),
            Some("Executed."),
            Some("Executed."),
            Some("visible"),
            Some("project checks")
        )
    );
    let id = ran["task"]["id"].as_str().unwrap();
    let pane = wait_until("the one-shot pane to close", WAIT, || {
        query::<String>(
            &state,
            &format!(
                "SELECT pane_state || ': ' || COALESCE(pane_note, '') FROM task
                 WHERE id = '{id}' AND pane_state IN ('closed', 'kept')"
            ),
        )
    });
    assert_eq!(pane, "closed: ");
    wait_until("the labelled tab to close", WAIT, || {
        let view = server.call("session.view", &json!({ "session_id": session }));
        let exists = view["windows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|window| window["label"] == "project checks");
        (!exists).then_some(())
    });
}

#[test]
#[ignore = "needs a Rex server"]
fn task_run_is_detached_without_adding_a_tab() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    let started = dir.path().join("started");
    let server = Server::start(dir.path(), None);
    let _daemon = Daemon::start(&server, &state);
    wait_until("the daemon's first epoch", WAIT, || {
        query::<i64>(&state, "SELECT id FROM epoch")
    });
    let (session, owner, _) = owner_and_run(&server, &state, dir.path(), "sleep 600");
    let before = server.call("session.view", &json!({ "session_id": session }));
    let window_count = before["windows"].as_array().unwrap().len();
    let script = format!(
        "printf started > '{}'; sleep 2; printf Executed.",
        started.display()
    );
    let mut command = task_command(
        &server,
        &state,
        &owner,
        &[
            "run",
            "--title",
            "quiet checks",
            "--window-label",
            "must not appear",
            "--",
            "/bin/sh",
            "-c",
            &script,
        ],
    );
    let client = command
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let worker = wait_until("the detached task registration", WAIT, || {
        query::<String>(
            &state,
            "SELECT l.live_id FROM task t JOIN live l ON l.lineage = t.worker_lineage
             WHERE t.title = 'quiet checks'",
        )
    });
    wait_until("the detached command to start", WAIT, || {
        started.exists().then_some(())
    });
    let during = server.call("session.view", &json!({ "session_id": session }));
    assert_eq!(during["windows"].as_array().unwrap().len(), window_count);
    let blocks = server.call("session.list_blocks", &json!({ "session_id": session }));
    assert_eq!(
        blocks["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|block| block["block_id"] == worker)
            .and_then(|block| block["placement"].as_str()),
        Some("detached")
    );
    let output = client.wait_with_output().unwrap();
    assert!(output.status.success());
    let ran: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(ran["placement"], "detached");
    assert!(ran["window_id"].is_null());
}

#[test]
#[ignore = "needs a Rex server"]
fn task_run_keeps_a_failed_pane_when_asked_and_returns_its_output() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    let server = Server::start(dir.path(), None);
    let _daemon = Daemon::start(&server, &state);
    wait_until("the daemon's first epoch", WAIT, || {
        query::<i64>(&state, "SELECT id FROM epoch")
    });
    let (session, owner, _) = owner_and_run(&server, &state, dir.path(), "sleep 600");
    let output = run_task(
        &server,
        &state,
        &owner,
        &[
            "run",
            "--title",
            "failing check",
            "--keep-on-failure",
            "--",
            "/bin/sh",
            "-c",
            "printf Broken.; exit 7",
        ],
    );
    assert_eq!(output.status.code(), Some(4));
    let ran: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        (
            ran["task"]["state"].as_str(),
            ran["task"]["note"].as_str(),
            ran["output"].as_str(),
            ran["task"]["released_at"].is_null(),
            ran["task"]["pane"]["state"].as_str(),
        ),
        (
            Some("failed"),
            Some("exited 7"),
            Some("Broken."),
            true,
            Some("open")
        )
    );
    let id = ran["task"]["id"].as_str().unwrap();
    let worker = ran["pane_id"].as_str().unwrap();
    wait_until("the failed detached pane to be shown", WAIT, || {
        let blocks = server.call("session.list_blocks", &json!({ "session_id": session }));
        blocks["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|block| block["block_id"] == worker && block["placement"] == "placed")
            .map(|_| ())
    });
    let view = server.call("session.view", &json!({ "session_id": session }));
    assert!(
        view["windows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|window| window["label"] == "failing check")
    );
    task(&server, &state, &owner, &["release", id]);
    wait_until("the failed pane to close after release", WAIT, || {
        query::<String>(
            &state,
            &format!("SELECT pane_state FROM task WHERE id = '{id}' AND pane_state = 'closed'"),
        )
    });
}
