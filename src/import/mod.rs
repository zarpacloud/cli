//! `zarpa import`: moving a project from another backend into Zarpa.
pub mod appwrite;
pub mod data;
mod documents;
pub mod firebase;
pub mod pocketbase;
pub mod report;
pub mod state;
pub mod supabase;
mod users;

use crate::http::ApiError;
use crate::project::Created;
use anyhow::bail;
use state::State;

/// A target error: `401`/`403` stop the import (the login cannot write
/// there; nothing is silently skipped), anything else is the item's
/// failure. The reason never quotes the engine's message.
pub(crate) fn target_failure(e: &ApiError) -> anyhow::Result<String> {
    if matches!(e.status, 401 | 403) {
        bail!(
            "Zarpa refused the write ({} {}): this login cannot write to the project. Log in with write access \
             (zarpa login) and run zarpa import appwrite --resume",
            e.status,
            e.kind
        );
    }
    Ok(if e.status == 0 { e.kind.clone() } else { format!("{} ({})", e.kind, e.status) })
}

pub(crate) fn tally(state: &mut State, key: &str, r: Result<Created, ApiError>, item: &str) -> anyhow::Result<bool> {
    match r {
        Ok(Created::New) => state.count(key).imported += 1,
        Ok(Created::Existed) => state.count(key).existed += 1,
        Err(e) => {
            let reason = target_failure(&e)?;
            state.count(key).failed += 1;
            state.fail(item, reason);
            return Ok(false);
        }
    }
    Ok(true)
}
