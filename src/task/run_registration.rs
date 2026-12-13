use anyhow::Result;
use rusqlite::{Transaction, params};

use super::NewTask;

impl NewTask<'_> {
    pub(super) fn insert_run(&self, tx: &Transaction, id: &str) -> Result<()> {
        let Some(keep_on_failure) = self.keep_on_failure else {
            return Ok(());
        };
        let placement = self.run_placement.unwrap_or("visible");
        tx.execute(
            "INSERT INTO task_run
               (task_id, keep_on_failure, initial_placement, window_label, display_state)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                id,
                keep_on_failure,
                placement,
                self.window_label.unwrap_or(self.title),
                if placement == "detached" {
                    "hidden"
                } else {
                    "shown"
                }
            ],
        )?;
        Ok(())
    }
}
