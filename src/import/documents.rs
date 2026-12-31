//! Copying documents of an Appwrite project in batches.
//!
//! A batch is one engine transaction: create it, stage the documents as
//! `create` operations, commit. The engine applies them in order in a single
//! database transaction, so a batch lands whole or not at all, and the
//! documents keep their ids, permissions, dates and relative order. The bulk
//! route (`documents` on `POST`) is not used on purpose: it ignores
//! `$createdAt` and `$updatedAt`.
//!
//! When a batch is refused (a document already there, a value the schema
//! does not take), its documents go one by one, which names the ones that
//! fail and counts the ones that existed.
use super::state::{State, add_checksum};
use super::{tally, target_failure};
use crate::http::ApiError;
use crate::project::{Method, ProjectApi};
use serde_json::{Map, Value, json};

/// Operations one engine transaction holds.
pub const BATCH_DOCUMENTS: usize = 100;
/// JSON bytes of one batch (the engine refuses bodies over 2 MiB).
pub const BATCH_BYTES: usize = 1024 * 1024;

/// Document fields that belong to the source, not the data.
const SOURCE_FIELDS: [&str; 4] = ["$databaseId", "$collectionId", "$sequence", "$tenant"];

/// The collection being filled.
pub(super) struct Target<'a> {
    api: &'a ProjectApi,
    db: &'a str,
    collection: &'a str,
    /// Key of its counts and cursor in the state.
    key: &'a str,
    /// Off once the engine says it has no transactions.
    batches: bool,
}

impl<'a> Target<'a> {
    pub(super) fn new(api: &'a ProjectApi, db: &'a str, collection: &'a str, key: &'a str) -> Target<'a> {
        Target { api, db, collection, key, batches: true }
    }

    /// Copies one page, moving the cursor past every document dealt with.
    pub(super) fn copy(&mut self, state: &mut State, page: &[Value]) -> anyhow::Result<()> {
        let docs: Vec<Value> = page.iter().map(clean).collect();
        for batch in split(&docs) {
            if self.batches && batch.len() > 1 {
                match self.commit("create", batch) {
                    Ok(()) => {
                        for d in batch {
                            self.seen(state, d);
                        }
                        state.count(self.key).imported += batch.len() as u64;
                        continue;
                    }
                    // Without write access nothing else can work: stop here.
                    Err(e) => drop(target_failure(&e)?),
                }
            }
            for d in batch {
                let item = format!("document {}/{}/{}", self.db, self.collection, id(d));
                tally(state, self.key, self.api.create_document(self.db, self.collection, d), &item)?;
                self.seen(state, d);
            }
        }
        Ok(())
    }

    /// Writes again documents the source changed after they were copied;
    /// `false` when some could not be written.
    pub(super) fn refresh(&mut self, state: &mut State, page: &[Value]) -> anyhow::Result<bool> {
        let mut whole = true;
        let docs: Vec<Value> = page.iter().map(clean).collect();
        for batch in split(&docs) {
            if self.batches && batch.len() > 1 {
                match self.commit("upsert", batch) {
                    Ok(()) => {
                        state.count(self.key).updated += batch.len() as u64;
                        continue;
                    }
                    Err(e) => drop(target_failure(&e)?),
                }
            }
            for d in batch {
                match self.upsert(d) {
                    Ok(_) => state.count(self.key).updated += 1,
                    Err(e) => {
                        let reason = target_failure(&e)?;
                        whole = false;
                        state.count(self.key).failed += 1;
                        state.fail(format!("changed document {}/{}/{}", self.db, self.collection, id(d)), reason);
                    }
                }
            }
        }
        Ok(whole)
    }

    fn upsert(&self, doc: &Value) -> Result<Value, ApiError> {
        let seg = crate::console::seg;
        let path =
            format!("/databases/{}/collections/{}/documents/{}", seg(self.db)?, seg(self.collection)?, seg(id(doc))?);
        let mut data = doc.clone();
        let mut body = json!({});
        if let Some(o) = data.as_object_mut() {
            o.remove("$id");
            if let Some(p) = o.remove("$permissions") {
                body["permissions"] = p;
            }
        }
        body["data"] = data;
        self.api.call(Method::PUT, &path, &body)
    }

    /// Counts a document and moves the cursor to it.
    fn seen(&self, state: &mut State, doc: &Value) {
        let count = state.count(self.key);
        count.read += 1;
        add_checksum(count, doc.to_string().as_bytes());
        state.cursors.insert(self.key.to_string(), id(doc).to_string());
    }

    fn commit(&mut self, action: &str, batch: &[Value]) -> Result<(), ApiError> {
        let base = "/databases/transactions";
        let created = self.api.call(Method::POST, base, &json!({})).inspect_err(|e| {
            if matches!(e.status, 404 | 405 | 501) {
                self.batches = false;
            }
        })?;
        let path = format!("{base}/{}", crate::console::seg(id(&created))?);
        let operations: Vec<Value> = batch.iter().map(|d| self.operation(action, d)).collect();
        let done = self
            .api
            .call(Method::POST, &format!("{path}/operations"), &json!({"operations": operations}))
            .and_then(|_| self.api.call(Method::PATCH, &path, &json!({"commit": true})));
        if let Err(e) = done {
            // Best effort: the engine also drops it when it expires.
            let _ = self.api.delete(&path);
            return Err(e);
        }
        Ok(())
    }

    /// `doc` as a staged `action`: `$permissions` and dates travel in `data`.
    fn operation(&self, action: &str, doc: &Value) -> Value {
        let mut data = doc.clone();
        if let Some(o) = data.as_object_mut() {
            o.remove("$id");
        }
        json!({"action": action, "databaseId": self.db, "collectionId": self.collection, "documentId": id(doc),
            "data": data})
    }
}

/// `doc` without the fields that belong to the source.
fn clean(doc: &Value) -> Value {
    let fields: Map<String, Value> = doc
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(k, _)| !SOURCE_FIELDS.contains(&k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    Value::Object(fields)
}

fn id(v: &Value) -> &str {
    v["$id"].as_str().unwrap_or_default()
}

/// `docs` in order, in runs of at most [`BATCH_DOCUMENTS`] and
/// [`BATCH_BYTES`]; a larger document gets a run of its own.
fn split(docs: &[Value]) -> Vec<&[Value]> {
    let (mut out, mut start, mut bytes) = (Vec::new(), 0, 0);
    for (i, d) in docs.iter().enumerate() {
        let size = d.to_string().len();
        if i > start && (i - start == BATCH_DOCUMENTS || bytes + size > BATCH_BYTES) {
            out.push(&docs[start..i]);
            (start, bytes) = (i, 0);
        }
        bytes += size;
    }
    if start < docs.len() {
        out.push(&docs[start..]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_keeps_order_and_both_limits() {
        let small: Vec<Value> = (0..250).map(|i| json!({"$id": i.to_string()})).collect();
        let sizes: Vec<usize> = split(&small).iter().map(|b| b.len()).collect();
        assert_eq!(sizes, [100, 100, 50]);
        assert_eq!(split(&small).concat(), small);

        let text = "x".repeat(BATCH_BYTES * 2 / 5);
        let big: Vec<Value> = (0..5).map(|i| json!({"$id": i.to_string(), "t": text})).collect();
        let sizes: Vec<usize> = split(&big).iter().map(|b| b.len()).collect();
        assert_eq!(sizes, [2, 2, 1]);

        let huge = [json!({"$id": "a"}), json!({"$id": "b", "t": "x".repeat(BATCH_BYTES + 1)}), json!({"$id": "c"})];
        assert_eq!(split(&huge).iter().map(|b| b.len()).collect::<Vec<_>>(), [1, 1, 1]);
        assert!(split(&[]).is_empty());
    }
}
