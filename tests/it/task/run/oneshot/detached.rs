use std::process::Stdio;

use super::*;

#[test]
#[ignore = "needs a Rex server"]
fn daemon_releases_a_successful_task_run_after_its_client_dies() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    let started = dir.path().join("started");
    let server = Server::start(dir.path(), None);
    let _daemon = Daemon::start(&server, &state);
    wait_until("the daemon's first epoch", WAIT, || {
        query::<i64>(&state, "SELECT id FROM epoch")
    });
    let (session, owner, _) = owner_and_run(&server, &state, dir.path(), "sleep 600");
    let script = format!(
        "printf started > '{}'; sleep 2; printf Done.",
        started.display()
    );
    let mut client = task_command(
        &server,
        &state,
        &owner,
        &[
            "run",
            "--title",
            "detached success",
            "--window-label",
            "verify",
            "--",
            "/bin/sh",
            "-c",
            &script,
        ],
    )
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .spawn()
    .unwrap();
    let id = wait_until("the task registration", WAIT, || {
        query::<String>(
            &state,
            "SELECT id FROM task WHERE title = 'detached success'",
        )
    });
    wait_until("the command to start", WAIT, || {
        started.exists().then_some(())
    });
    let view = server.call("session.view", &json!({ "session_id": session }));
    assert!(
        !view["windows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|window| window["label"] == "verify")
    );
    client.kill().unwrap();
    client.wait().unwrap();
    wait_until("the daemon to release the finished run", WAIT, || {
        query::<String>(
            &state,
            &format!(
                "SELECT task_round.state || ':' || (task.released_at IS NOT NULL)
                   || ':' || task.pane_state
                 FROM task JOIN task_round ON task_round.task_id = task.id
                 WHERE task.id = '{id}'"
            ),
        )
        .filter(|state| state == "completed:1:closed")
    });
}

#[test]
#[ignore = "needs a Rex server"]
fn an_external_wait_does_not_take_over_a_task_run_lifecycle() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    let started = dir.path().join("started");
    let server = Server::start(dir.path(), None);
    let _daemon = Daemon::start(&server, &state);
    wait_until("the daemon's first epoch", WAIT, || {
        query::<i64>(&state, "SELECT id FROM epoch")
    });
    let (_, owner, _) = owner_and_run(&server, &state, dir.path(), "sleep 600");
    let script = format!(
        "printf started > '{}'; sleep 2; printf Done.",
        started.display()
    );
    let mut client = task_command(
        &server,
        &state,
        &owner,
        &[
            "run",
            "--title",
            "observed success",
            "--window-label",
            "verify",
            "--",
            "/bin/sh",
            "-c",
            &script,
        ],
    )
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .spawn()
    .unwrap();
    let id = wait_until("the task registration", WAIT, || {
        query::<String>(
            &state,
            "SELECT id FROM task WHERE title = 'observed success'",
        )
    });
    wait_until("the command to start", WAIT, || {
        started.exists().then_some(())
    });
    let waited = task(&server, &state, &owner, &["wait", &id, "--timeout", "20"]);
    assert_eq!(
        (waited["state"].as_str(), waited["result"].as_str()),
        (Some("completed"), Some("Done."))
    );
    assert!(client.wait().unwrap().success());
    wait_until("the daemon to release the observed run", WAIT, || {
        query::<String>(
            &state,
            &format!(
                "SELECT (released_at IS NOT NULL) || ':' || pane_state
                 FROM task WHERE id = '{id}'"
            ),
        )
        .filter(|state| state == "1:closed")
    });
}

#[test]
#[ignore = "needs a Rex server"]
fn daemon_keeps_a_failed_task_run_when_asked_after_its_client_dies() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    let started = dir.path().join("started");
    let server = Server::start(dir.path(), None);
    let _daemon = Daemon::start(&server, &state);
    wait_until("the daemon's first epoch", WAIT, || {
        query::<i64>(&state, "SELECT id FROM epoch")
    });
    let (session, owner, _) = owner_and_run(&server, &state, dir.path(), "sleep 600");
    let script = format!(
        "printf started > '{}'; sleep 2; printf Broken.; exit 7",
        started.display()
    );
    let mut client = task_command(
        &server,
        &state,
        &owner,
        &[
            "run",
            "--title",
            "detached failure",
            "--keep-on-failure",
            "--window-label",
            "verify",
            "--",
            "/bin/sh",
            "-c",
            &script,
        ],
    )
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .spawn()
    .unwrap();
    let id = wait_until("the task registration", WAIT, || {
        query::<String>(
            &state,
            "SELECT id FROM task WHERE title = 'detached failure'",
        )
    });
    wait_until("the command to start", WAIT, || {
        started.exists().then_some(())
    });
    client.kill().unwrap();
    client.wait().unwrap();
    wait_until("the daemon to finish the failed run", WAIT, || {
        query::<String>(
            &state,
            &format!(
                "SELECT task_round.state || ':' || (task.released_at IS NULL) || ':' || task.pane_state
                 FROM task JOIN task_round ON task_round.task_id = task.id
                 WHERE task.id = '{id}'"
            ),
        )
        .filter(|state| state == "failed:1:open")
    });
    wait_until("the daemon to show the failed detached run", WAIT, || {
        let view = server.call("session.view", &json!({ "session_id": session }));
        let shown = view["windows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|window| window["label"] == "verify");
        query::<String>(
            &state,
            &format!(
                "SELECT display_state FROM task_run
                 WHERE task_id = '{id}' AND display_state = 'shown'"
            ),
        )
        .filter(|_| shown)
    });
    let blocks = server.call("session.list_blocks", &json!({ "session_id": session }));
    assert!(
        !blocks["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|block| block["label"] == format!("rexume display {id}")),
        "the display placeholder is still open: {blocks}"
    );
    assert!(
        run_task(&server, &state, &owner, &["release", &id])
            .status
            .success()
    );
    wait_until("the released failed pane to close", WAIT, || {
        query::<String>(
            &state,
            &format!("SELECT pane_state FROM task WHERE id = '{id}' AND pane_state = 'closed'"),
        )
    });
}
