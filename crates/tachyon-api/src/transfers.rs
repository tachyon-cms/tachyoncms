//! Transfers (S2): a source file uploaded for import, or a file an export made, with its
//! record and ledger (`tachyon_db::transfers`), under `/api/admin/transfers`.

use tachyon_media::storage::Storages;

use crate::ImportConfig;

/// Refuses `[import]` settings the server can't serve: a `batch_rows` outside 50 to 500,
/// or a `storage` that isn't configured.
pub(crate) fn check_config(c: &ImportConfig, storages: &Storages) -> Result<(), String> {
    if !ImportConfig::BATCH_ROWS.contains(&c.batch_rows) {
        return Err(format!(
            "import.batch_rows is {}; it has to be 50 to 500",
            c.batch_rows
        ));
    }
    if storages.get(c.storage_name()).is_none() {
        return Err(format!(
            "import.storage is `{}`, which isn't a configured storage",
            c.storage_name()
        ));
    }
    Ok(())
}
