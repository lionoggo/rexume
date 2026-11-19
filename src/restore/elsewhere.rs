use anyhow::Result;
use rusqlite::{Connection, Transaction, params};

use super::Open;
use crate::task;

pub fn opened_elsewhere(conn: &Connection, id: &str) -> Result<bool> {
    Ok(conn.query_row(OPENED_ELSEWHERE, params![id], |row| row.get(0))?)
}

/// `o.instance_id = r.instance_id` catches a conversation someone reopened on this instance
/// before the plan. A report in the plan's millisecond counts as later: keeping the shell is the
/// safe side.
pub(crate) const OPENED_ELSEWHERE: &str = "SELECT EXISTS (SELECT 1 FROM restore r JOIN occupant o
  ON o.runtime = r.runtime AND o.native_id = r.native_id
  WHERE r.id = ?1 AND o.block_lineage != r.block_lineage
    AND (o.reported_at >= r.created_at OR o.instance_id = r.instance_id))";

pub(super) const OPENED_IN_ANOTHER_PANE: &str = "the conversation was opened in another pane";

/// Each other pane of an earlier instance that showed this conversation and has no restore here
/// left its open rounds to this restore's record; with nothing started, they end too.
pub(super) fn end_left(tx: &Transaction, instance: &str, restore: &Open) -> Result<()> {
    task::end_left_to_server(tx, instance, &restore.block)?;
    let deferred: Vec<String> = tx
        .prepare(
            "SELECT o.block_lineage FROM restore r JOIN occupant o
               ON o.runtime = r.runtime AND o.native_id = r.native_id
             WHERE r.id = ?1 AND o.block_lineage != r.block_lineage AND o.instance_id IS NOT ?2
               AND NOT EXISTS (SELECT 1 FROM restore p
                               WHERE p.instance_id = ?2 AND p.block_lineage = o.block_lineage)",
        )?
        .query_map(params![restore.id, instance], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for block in deferred {
        task::end_left_to_server(tx, instance, &block)?;
    }
    Ok(())
}
