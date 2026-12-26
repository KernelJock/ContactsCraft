//! Optional runtime logger hook allowing `contactscraft-sync` to emit redacted
//! progress and error diagnostics without coupling to a specific logging crate.

use std::sync::OnceLock;

/// Callback accepting `(level, message)` where `level` is `"INFO"`, `"WARN"`, or `"ERROR"`.
pub type SyncLogFn = fn(&str, &str);

static SYNC_LOGGER: OnceLock<SyncLogFn> = OnceLock::new();

/// Register the global sync logger callback (first registration wins).
pub fn set_sync_logger(logger: SyncLogFn) {
    let _ = SYNC_LOGGER.set(logger);
}

pub(crate) fn sync_log_info(message: &str) {
    if let Some(logger) = SYNC_LOGGER.get() {
        logger("INFO", message);
    }
}

pub(crate) fn sync_log_warn(message: &str) {
    if let Some(logger) = SYNC_LOGGER.get() {
        logger("WARN", message);
    }
}

pub(crate) fn sync_log_error(message: &str) {
    if let Some(logger) = SYNC_LOGGER.get() {
        logger("ERROR", message);
    }
}
