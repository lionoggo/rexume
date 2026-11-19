use super::*;

/// Retention bounds `task` and `notice`, so their scans are allowed.
#[test]
fn every_pass_statement_uses_an_index() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let (open, finished, blocked, episode) = (
        Some("task_round_open"),
        Some("notice_finished"),
        Some("notice_blocked_unsent"),
        Some("blocked_episode_open"),
    );
    let statements: [(&str, &str, Option<&str>); 31] = [
        ("OPEN_ROUNDS", &OPEN_ROUNDS, open),
        ("outcome::ROUND", &outcome::ROUND, None),
        ("evidence::PANE", evidence::PANE, None),
        ("WORKER_ROUNDS", &WORKER_ROUNDS, open),
        ("blocked::BEGIN", blocked::BEGIN, None),
        ("blocked::RESUME", blocked::RESUME, None),
        ("blocked::END", &blocked::END, episode),
        ("blocked::ON_PANE", &blocked::ON_PANE, open),
        ("cleanup::CLAIM", &cleanup::CLAIM, open),
        ("cleanup::DUE", &cleanup::DUE, open),
        ("notice::PENDING", &notice::PENDING, open),
        ("notice::receipt::SENT", notice::receipt::SENT, None),
        ("notice::READY_OWNER", notice::READY_OWNER, None),
        ("notice::CLAIM", notice::CLAIM, None),
        ("notice::STILL_WANTED", &notice::STILL_WANTED, None),
        (
            "notice::SUPERSEDE_FINISHED",
            &notice::SUPERSEDE_FINISHED,
            finished,
        ),
        (
            "notice::SUPERSEDE_BLOCKED",
            &notice::SUPERSEDE_BLOCKED,
            blocked,
        ),
        ("TAKEN", TAKEN, None),
        ("queue::STANDING", &queue::STANDING, open),
        ("queue::START_NEXT", queue::START_NEXT, None),
        ("queue::QUEUED_ROUNDS", queue::QUEUED_ROUNDS, None),
        ("request::PENDING", &request::PENDING, open),
        ("request::WORKER", request::WORKER, None),
        ("request::CLAIM", &request::CLAIM, None),
        ("request::ROUND_OPEN", &request::ROUND_OPEN, None),
        ("request::SENT", &request::SENT, open),
        ("restore::OPEN_RESTORES", restore::OPEN_RESTORES, None),
        (
            "restore::elsewhere::OPENED_ELSEWHERE",
            restore::elsewhere::OPENED_ELSEWHERE,
            None,
        ),
        ("restore::FOREGROUND", restore::FOREGROUND, None),
        ("restore::OPEN_COMMANDS", restore::OPEN_COMMANDS, None),
        (
            "commands::capture::RECORDED",
            crate::commands::capture::RECORDED,
            None,
        ),
    ];
    for (name, sql, partial) in statements {
        let mut plan = store.conn().prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
        let mut rows = plan.raw_query();
        let mut details = Vec::new();
        while let Some(row) = rows.next()? {
            details.push(row.get::<_, String>(3)?);
        }
        for detail in &details {
            let Some(scanned) = detail
                .strip_prefix("SCAN ")
                .filter(|scanned| *scanned != "CONSTANT ROW")
            else {
                continue;
            };
            let table = scanned.split(' ').next().unwrap_or_default();
            assert!(
                detail.contains("task_round_open") || ["t", "task", "n", "notice"].contains(&table),
                "{name}: {detail}"
            );
        }
        for index in [open, finished, blocked, episode].into_iter().flatten() {
            assert_eq!(
                details.iter().any(|d| d.contains(index)),
                partial == Some(index),
                "{name}: {details:?}"
            );
        }
    }
    Ok(())
}
