//! The documents phase, whole or for chosen collections ahead of the rest.
//!
//! A large collection takes long to copy, and an app should not be stopped
//! for all of it. `--collections` copies the documents of some collections
//! while the source is still in use. The state keeps when that began, so a
//! later run brings what was added (the cursor) and what was changed
//! (`$updatedAt` since then) in them. A document deleted at the source after
//! it was copied stays on Zarpa: choose collections that only grow or change.
use super::appwrite::{PAGE, id, pages, src_err};
use super::state::State;
use super::{documents, target_failure};
use crate::console::seg;
use crate::project::ProjectApi;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::Path;
use time::macros::format_description;
use time::{Duration, OffsetDateTime};

/// Taken off the start of a copy: this computer's clock may run ahead of
/// the source's, and a write in flight carries an earlier date.
const CLOCK_MARGIN: Duration = Duration::minutes(10);

/// What `--collections` names: `<database>/<collection>`, or `<database>`
/// for all of its collections.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chosen(Vec<(String, Option<String>)>);

impl Chosen {
    pub fn parse(list: &str) -> Result<Chosen, String> {
        let mut out = Vec::new();
        for item in list.split(',').map(str::trim).filter(|i| !i.is_empty()) {
            let (db, collection) = match item.split_once('/') {
                Some((db, c)) => (db, Some(c.to_string())),
                None => (item, None),
            };
            if db.is_empty() || collection.as_deref().is_some_and(|c| c.is_empty() || c.contains('/')) {
                return Err(format!(
                    "--collections {}: write <database>/<collection>, or <database> for all of its collections",
                    crate::term::line(item)
                ));
            }
            out.push((db.to_string(), collection));
        }
        if out.is_empty() { Err("--collections names no collection".into()) } else { Ok(Chosen(out)) }
    }

    pub fn has(&self, db: &str, collection: &str) -> bool {
        self.0.iter().any(|(d, c)| d == db && c.as_deref().is_none_or(|c| c == collection))
    }

    /// The first name `held` (the source's collections) does not have.
    pub fn missing<'a>(&'a self, held: &[(&str, &str)]) -> Option<String> {
        let known = |(d, c): &&'a (String, Option<String>)| {
            held.iter().any(|(hd, hc)| hd == d && c.as_deref().is_none_or(|c| c == *hc))
        };
        self.0.iter().find(|n| !known(n)).map(|(d, c)| match c {
            Some(c) => format!("{d}/{c}"),
            None => d.clone(),
        })
    }
}

/// Copies the documents of every collection, or of the chosen ones. `false`
/// when a changed document could not be written: Zarpa then holds its old
/// values and permissions, so the phase is not finished and the next run asks
/// for the same changes again.
pub(super) fn copy(
    src: &ProjectApi,
    dst: &ProjectApi,
    dir: &Path,
    state: &mut State,
    chosen: Option<&Chosen>,
) -> anyhow::Result<bool> {
    let mut whole = true;
    for db in src.list_all("/databases", "databases", "$id").map_err(src_err("databases"))? {
        let db_id = id(&db);
        let path = format!("/databases/{}/collections", seg(&db_id)?);
        for c in src.list_all(&path, "collections", "$id").map_err(src_err("collections"))? {
            let c_id = id(&c);
            if chosen.is_some_and(|ch| !ch.has(&db_id, &c_id)) {
                continue;
            }
            let key = format!("documents/{db_id}/{c_id}");
            let docs = format!("{path}/{}/documents", seg(&c_id)?);
            let start = stamp(OffsetDateTime::now_utc() - CLOCK_MARGIN);
            let since = state.ahead.get(&key).cloned();
            if since.is_none() && chosen.is_some() {
                if state.cursors.contains_key(&key) {
                    anyhow::bail!(
                        "{db_id}/{c_id} was already being copied without --collections, so its changes since then \
                         are unknown: finish with --resume alone, or start over from another folder"
                    );
                }
                // Before the first page: a copy that stops keeps its start.
                state.ahead.insert(key.clone(), start.clone());
            }
            if state.ahead.contains_key(&key) {
                // Whatever run comes next reads the schema again, however this
                // one ends: collections added and access changed since
                // ([`same_access`]).
                state.done.remove("schema");
            }
            let mut target = documents::Target::new(dst, &db_id, &c_id, &key);
            pages(src, dir, state, &key, &docs, "documents", |state, page| target.copy(state, page))?;
            if let Some(since) = since {
                state.retry(&format!("changed document {db_id}/{c_id}/"));
                if changes(src, state, &docs, &since, &mut target)? {
                    state.ahead.insert(key, start);
                } else {
                    whole = false;
                }
                state.save(dir)?;
            }
        }
    }
    Ok(whole)
}

/// Who can reach a container: its permissions, and whether its items carry
/// their own.
pub(super) type Access = (Vec<String>, bool);

/// After a copy ahead, reports a collection or bucket whose access at the
/// source is not the one it has on Zarpa: it was changed in between, and
/// people must not keep an access that was taken away. `read` takes the
/// access out of Zarpa's answer for `path`.
pub(super) fn same_access(
    dst: &ProjectApi,
    state: &mut State,
    item: &str,
    path: &str,
    source: Access,
    read: impl Fn(&Value) -> anyhow::Result<Access>,
) -> anyhow::Result<()> {
    if state.ahead.is_empty() {
        return Ok(());
    }
    let item = format!("{item}: permissions");
    state.retry(&item);
    let held = match dst.get_opt(path) {
        Ok(Some(raw)) => read(&raw)?,
        Ok(None) => return Ok(()),
        Err(e) => {
            let reason = target_failure(&e)?;
            state.fail_first(item, format!("not checked: {reason}"));
            return Ok(());
        }
    };
    let set = |p: &[String]| p.iter().cloned().collect::<BTreeSet<_>>();
    if set(&held.0) != set(&source.0) || held.1 != source.1 {
        state.fail_first(item, "changed at the source since the first copy; set them on Zarpa by hand");
    }
    Ok(())
}

/// Copies again the documents written at the source since `since`.
fn changes(
    src: &ProjectApi,
    state: &mut State,
    path: &str,
    since: &str,
    target: &mut documents::Target,
) -> anyhow::Result<bool> {
    let written = json!({"method": "greaterThanEqual", "attribute": "$updatedAt", "values": [since]});
    let mut after: Option<String> = None;
    let mut whole = true;
    loop {
        let page: Vec<Value> = src
            .page_where(path, "documents", after.as_deref(), PAGE, std::slice::from_ref(&written))
            .map_err(src_err("changed documents"))?;
        whole &= target.refresh(state, &page)?;
        if page.len() < PAGE {
            return Ok(whole);
        }
        after = page.last().map(id);
    }
}

fn stamp(t: OffsetDateTime) -> String {
    t.format(format_description!("[year]-[month]-[day]T[hour]:[minute]:[second].000+00:00"))
        .expect("a UTC date always formats")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chosen_names_a_collection_or_a_whole_database() {
        let c = Chosen::parse(" main/notes, logs ").unwrap();
        assert!(c.has("main", "notes") && c.has("logs", "any"));
        assert!(!c.has("main", "users") && !c.has("other", "notes"));
        assert_eq!(c.missing(&[("main", "notes"), ("logs", "a")]), None);
        assert_eq!(c.missing(&[("main", "users"), ("logs", "a")]).as_deref(), Some("main/notes"));
        assert_eq!(c.missing(&[("main", "notes")]).as_deref(), Some("logs"));
        for bad in ["", " , ", "/notes", "main/", "main/a/b"] {
            assert!(Chosen::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn stamp_is_a_date_appwrite_takes() {
        assert_eq!(stamp(OffsetDateTime::UNIX_EPOCH), "1970-01-01T00:00:00.000+00:00");
    }
}
