//! Interrupted uploads (review M3). The engine lets at most two uploads
//! per function or site be in progress and removes an abandoned one only
//! after 24 hours, so a deploy that stops between chunks would lock the
//! next deploys out with `429`. While a chunked upload is in progress its
//! deployment is recorded here; a failed chunk, Ctrl-C or SIGTERM deletes
//! it on the engine (best effort, short timeout) before zarpa stops.
use crate::http::{Http, Secret};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

/// Time allowed for the cancel request.
pub const CANCEL_TIMEOUT: Duration = Duration::from_secs(10);

/// The partial upload to delete: `DELETE <url>` with the project key.
#[derive(Debug, Clone)]
pub struct Pending {
    pub url: String,
    pub project: String,
    pub key: Secret,
}

static PENDING: Mutex<Option<Pending>> = Mutex::new(None);

/// Records (or, with `None`, forgets) the upload in progress.
pub fn set(p: Option<Pending>) {
    *PENDING.lock().unwrap_or_else(PoisonError::into_inner) = p;
}

/// Deletes the recorded partial upload, if any, and forgets it. Returns
/// whether the engine confirmed (`2xx`, or `404`: already gone).
pub fn cancel_pending() -> Option<bool> {
    let p = PENDING.lock().unwrap_or_else(PoisonError::into_inner).take()?;
    Some(cancel(&p))
}

/// `DELETE` of one partial upload; never retried, never waits long.
pub fn cancel(p: &Pending) -> bool {
    let http = Http::new();
    let rb = http
        .client()
        .delete(&p.url)
        .timeout(CANCEL_TIMEOUT)
        .header("X-Appwrite-Project", &p.project)
        .header("X-Appwrite-Key", p.key.expose());
    match rb.send() {
        Ok(r) => r.status().is_success() || r.status().as_u16() == 404,
        Err(_) => false,
    }
}

/// Installs the Ctrl-C / SIGTERM handler of commands that upload code: it
/// cancels the upload in progress, then exits with 130.
pub fn install() {
    // A second handler cannot be installed; the first one is the same.
    let _ = ctrlc::set_handler(|| {
        match cancel_pending() {
            Some(true) => eprintln!("zarpa: interrupted; the partial upload was canceled on the engine"),
            Some(false) => eprintln!(
                "zarpa: interrupted; the partial upload could not be canceled (the engine removes it after 24 h, \
                 or delete it in the console)"
            ),
            None => eprintln!("zarpa: interrupted"),
        }
        std::process::exit(130);
    });
}
