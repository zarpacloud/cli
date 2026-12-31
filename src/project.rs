//! The Appwrite-compatible project routes (`/v1/databases`, `/v1/storage`,
//! `/v1/users`, `/v1/teams`) with a project key in `X-Appwrite-Key`.
//!
//! With [`KeySource::Session`] the key is a 15-minute session key minted
//! through the console on first use. When the engine answers `401
//! user_unauthorized` (the key expired mid-apply, or was revoked), the client
//! mints a fresh one and retries that request once; a second `401` is
//! returned to the caller. Other `401`s (a scope the key lacks) are returned
//! at once: a new key of the same role would be refused the same way.
use crate::console::{ConsoleApi, seg};
use crate::endpoint::Endpoint;
use crate::http::{self, ApiError, Http, Secret};
use crate::interrupt;
use crate::manifest::{
    AttrType, Attribute, Bucket, Collection, Database, Index, IndexType, Order, SeedMember, SeedTeam, SeedUser,
};
pub use reqwest::Method;
use reqwest::blocking::Response;
use serde_json::{Map, Value, json};
use std::sync::{Mutex, PoisonError};

/// Engine error type for an unknown, expired or revoked project key; the
/// only `401` worth a new session key.
pub const KEY_REFUSED: &str = "user_unauthorized";
/// Page size for list calls (the engine may clamp it lower).
const PAGE: usize = 100;
/// Upper bound on pages per list, so a misbehaving server cannot loop us.
const MAX_PAGES: usize = 1_000;
/// Chunk size of deployment uploads (the engine's and the SDKs').
pub const UPLOAD_CHUNK: usize = 5 * 1024 * 1024;
/// Time allowed for one upload request: the last chunk is inspected (and a
/// prebuilt site published) before the engine answers.
const UPLOAD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(300);

/// Where the project key comes from.
#[derive(Debug, Clone)]
pub enum KeySource {
    /// A key the user supplied; never re-minted.
    Fixed(Secret),
    /// Session keys minted for `project` through the console.
    Session(ConsoleApi, String),
}

/// Result of a create call that tolerates an earlier run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Created {
    New,
    /// The engine answered `409 *_already_exists`.
    Existed,
}

#[derive(Debug)]
pub struct ProjectApi {
    endpoint: Endpoint,
    project_id: String,
    source: KeySource,
    current: Mutex<Option<Secret>>,
    http: Http,
}

impl ProjectApi {
    pub fn new(endpoint: Endpoint, project_id: impl Into<String>, source: KeySource) -> ProjectApi {
        ProjectApi { endpoint, project_id: project_id.into(), source, current: Mutex::new(None), http: Http::new() }
    }

    /// The engine this client talks to.
    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    pub fn project_id(&self) -> &str {
        &self.project_id
    }

    /// The key to use; `fresh` forces a new session key.
    fn key(&self, fresh: bool) -> Result<Secret, ApiError> {
        let (console, project) = match &self.source {
            KeySource::Fixed(k) => return Ok(k.clone()),
            KeySource::Session(console, project) => (console, project),
        };
        let mut current = self.current.lock().unwrap_or_else(PoisonError::into_inner);
        match current.as_ref() {
            Some(k) if !fresh => Ok(k.clone()),
            _ => {
                let k = console.session_key(project)?;
                *current = Some(k.clone());
                Ok(k)
            }
        }
    }

    fn send_once(
        &self,
        key: &Secret,
        method: &Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<&Value>,
    ) -> Result<Response, ApiError> {
        let mut rb = self
            .http
            .client()
            .request(method.clone(), format!("{}{path}", self.endpoint.v1()))
            .header("X-Appwrite-Project", &self.project_id)
            .header("X-Appwrite-Key", key.expose())
            .header(reqwest::header::ACCEPT, "application/json");
        if !query.is_empty() {
            rb = rb.query(query);
        }
        if let Some(b) = body {
            rb = rb.json(b);
        }
        self.http.send(rb)
    }

    /// One request under `/v1`, re-minting the session key once on `401`.
    fn send(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<&Value>,
    ) -> Result<Response, ApiError> {
        self.with_key(|key| self.send_once(key, &method, path, query, body))
    }

    /// Runs `call` with the current key; a session key refused with `401
    /// user_unauthorized` is minted again and `call` runs once more.
    fn with_key(&self, call: impl Fn(&Secret) -> Result<Response, ApiError>) -> Result<Response, ApiError> {
        let key = self.key(false)?;
        match call(&key) {
            Err(e) if e.status == 401 && e.kind == KEY_REFUSED && matches!(self.source, KeySource::Session(..)) => {
                let key = self.key(true)?;
                call(&key)
            }
            other => other,
        }
    }

    /// Mints a fresh session key now and returns its scopes (`None` for a
    /// fixed key, or when the engine does not list them). Commands that
    /// deploy code check them before anything is written.
    pub fn session_scopes(&self) -> Result<Option<Vec<String>>, ApiError> {
        let KeySource::Session(console, project) = &self.source else { return Ok(None) };
        let (key, scopes) = console.session_key_with_scopes(project)?;
        *self.current.lock().unwrap_or_else(PoisonError::into_inner) = Some(key);
        Ok(scopes)
    }

    // ------------------------------------------------- functions and sites

    /// `GET` a JSON resource under `/v1`; `None` on `404`.
    pub fn get_opt(&self, path: &str) -> Result<Option<Value>, ApiError> {
        match self.send(Method::GET, path, &[], None) {
            Ok(resp) => http::json(resp).map(Some),
            Err(e) if e.status == 404 => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// `GET` with query parameters.
    pub fn get_query(&self, path: &str, query: &[(&str, String)]) -> Result<Value, ApiError> {
        http::json(self.send(Method::GET, path, query, None)?)
    }

    /// `GET` of a binary answer (a deployment's code), at most `max` bytes.
    pub fn get_bytes(&self, path: &str, query: &[(&str, String)], max: u64) -> Result<Vec<u8>, ApiError> {
        use std::io::Read as _;
        let resp = self.send(Method::GET, path, query, None)?;
        let mut buf = Vec::new();
        resp.take(max + 1)
            .read_to_end(&mut buf)
            .map_err(|e| ApiError::local("network_error", format!("reading the download failed: {e}")))?;
        if buf.len() as u64 > max {
            return Err(ApiError::local("download_too_large", format!("the download is larger than {max} bytes")));
        }
        Ok(buf)
    }

    /// `DELETE`, with the answer's JSON body when there is one (a `202`
    /// that waits for approval carries its `approvalId`).
    pub fn delete_answer(&self, path: &str) -> Result<Option<Value>, ApiError> {
        let resp = self.send(Method::DELETE, path, &[], None)?;
        let text = resp.text().unwrap_or_default();
        Ok(serde_json::from_str(&text).ok())
    }

    /// `DELETE`; the answer's body is ignored.
    pub fn delete(&self, path: &str) -> Result<(), ApiError> {
        self.send(Method::DELETE, path, &[], None).map(drop)
    }

    /// A JSON request with a body; the answer's JSON, or `None` for an
    /// empty answer (`204`).
    pub fn call_answer(&self, method: Method, path: &str, body: &Value) -> Result<Option<Value>, ApiError> {
        let resp = self.send(method, path, &[], Some(body))?;
        let text = resp.text().unwrap_or_default();
        Ok(serde_json::from_str(&text).ok())
    }

    /// A JSON request with a body; the JSON answer.
    pub fn call(&self, method: Method, path: &str, body: &Value) -> Result<Value, ApiError> {
        http::json(self.send(method, path, &[], Some(body))?)
    }

    /// Uploads `archive` as a deployment (`POST` multipart, field `code`)
    /// with the text `fields`, the way the Appwrite SDKs do: one request up
    /// to 5 MiB, else 5 MiB chunks with `Content-Range`, the later ones
    /// naming the upload with `x-appwrite-id`. Returns the engine's answer
    /// to the last chunk (the deployment).
    pub fn upload(&self, path: &str, fields: &[(&str, String)], archive: &[u8]) -> Result<Value, ApiError> {
        self.upload_part(path, fields, ("code", "code.tar.gz", "application/gzip"), archive)
    }

    /// Uploads a storage file keeping its id (`POST …/files` multipart,
    /// chunked above 5 MiB like the SDKs). `409` counts as already there.
    pub fn upload_file(
        &self,
        bucket: &str,
        file_id: &str,
        name: &str,
        bytes: &[u8],
        permissions: &[String],
    ) -> Result<Created, ApiError> {
        let mut fields = vec![("fileId", file_id.to_string())];
        fields.extend(permissions.iter().map(|p| ("permissions[]", p.clone())));
        let path = format!("/storage/buckets/{}/files", seg(bucket)?);
        let file_name = if name.is_empty() { file_id } else { name };
        match self.upload_part(&path, &fields, ("file", file_name, "application/octet-stream"), bytes) {
            Ok(_) => Ok(Created::New),
            Err(e) if e.already_exists() => Ok(Created::Existed),
            Err(e) => Err(e),
        }
    }

    /// Uploads a storage file of `size` bytes read from `file`, keeping its
    /// id, 5 MiB at a time: at most one chunk is in memory, whatever the
    /// file's size. `409` counts as already there.
    pub fn upload_file_from(
        &self,
        bucket: &str,
        file_id: &str,
        name: &str,
        file: &mut std::fs::File,
        size: u64,
        permissions: &[String],
    ) -> Result<Created, ApiError> {
        use std::io::{Read as _, Seek as _, SeekFrom};
        let total = usize::try_from(size).map_err(|_| ApiError::local("argument_invalid", "the file is too large"))?;
        let mut fields = vec![("fileId", file_id.to_string())];
        fields.extend(permissions.iter().map(|p| ("permissions[]", p.clone())));
        let path = format!("/storage/buckets/{}/files", seg(bucket)?);
        let file_name = if name.is_empty() { file_id } else { name };
        let mut read = |start: usize, end: usize| -> Result<Vec<u8>, ApiError> {
            let io = |e: std::io::Error| ApiError::local("file_read_failed", format!("reading the file: {e}"));
            file.seek(SeekFrom::Start(start as u64)).map_err(io)?;
            let mut buf = vec![0; end - start];
            file.read_exact(&mut buf).map_err(io)?;
            Ok(buf)
        };
        match self.upload_chunks(&path, &fields, ("file", file_name, "application/octet-stream"), total, &mut read) {
            Ok(_) => Ok(Created::New),
            Err(e) if e.already_exists() => Ok(Created::Existed),
            Err(e) => Err(e),
        }
    }

    /// One page of a list route: at most `limit` items after `after`
    /// (`cursorAfter`), from the answer's `field` list.
    pub fn page(&self, path: &str, field: &str, after: Option<&str>, limit: usize) -> Result<Vec<Value>, ApiError> {
        self.page_where(path, field, after, limit, &[])
    }

    /// [`Self::page`] of the items that match `filters` (Appwrite queries).
    pub fn page_where(
        &self,
        path: &str,
        field: &str,
        after: Option<&str>,
        limit: usize,
        filters: &[Value],
    ) -> Result<Vec<Value>, ApiError> {
        let mut query = vec![("queries[]", json!({"method": "limit", "values": [limit]}).to_string())];
        query.extend(filters.iter().map(|f| ("queries[]", f.to_string())));
        if let Some(id) = after {
            query.push(("queries[]", json!({"method": "cursorAfter", "values": [id]}).to_string()));
        }
        let v = http::json(self.send(Method::GET, path, &query, None)?)?;
        v.get(field)
            .and_then(Value::as_array)
            .cloned()
            .ok_or_else(|| ApiError::unexpected(format!("{path}: the answer has no \"{field}\" list")))
    }

    /// The `total` a list route reports (for a dry run).
    pub fn total(&self, path: &str) -> Result<u64, ApiError> {
        let query = [("queries[]", json!({"method": "limit", "values": [1]}).to_string())];
        let v = http::json(self.send(Method::GET, path, &query, None)?)?;
        Ok(v.get("total").and_then(Value::as_u64).unwrap_or(0))
    }

    /// A create call that tolerates an earlier run (`409 *_already_exists`).
    pub fn create_at(&self, path: &str, body: &Value) -> Result<Created, ApiError> {
        self.create(path, body)
    }

    fn upload_part(
        &self,
        path: &str,
        fields: &[(&str, String)],
        part: (&str, &str, &str),
        archive: &[u8],
    ) -> Result<Value, ApiError> {
        self.upload_chunks(path, fields, part, archive.len(), &mut |start, end| Ok(archive[start..end].to_vec()))
    }

    /// The chunked upload of `total` bytes, each chunk taken from `chunk(start, end)`.
    fn upload_chunks(
        &self,
        path: &str,
        fields: &[(&str, String)],
        (part_name, file_name, mime): (&str, &str, &str),
        total: usize,
        chunk: &mut dyn FnMut(usize, usize) -> Result<Vec<u8>, ApiError>,
    ) -> Result<Value, ApiError> {
        let chunks = total.div_ceil(UPLOAD_CHUNK).max(1);
        let mut upload_id: Option<String> = None;
        let mut last = Value::Null;
        for index in 0..chunks {
            let start = index * UPLOAD_CHUNK;
            let end = (start + UPLOAD_CHUNK).min(total);
            let part = match chunk(start, end) {
                Ok(p) => p,
                Err(e) => return Err(self.abandon(e)),
            };
            let resp = self.with_key(|key| {
                let mut form = reqwest::blocking::multipart::Form::new();
                for (k, v) in fields {
                    form = form.text(k.to_string(), v.clone());
                }
                let code = reqwest::blocking::multipart::Part::bytes(part.clone())
                    .file_name(file_name.to_string())
                    .mime_str(mime)
                    .map_err(|e| ApiError::local("argument_invalid", e.to_string()))?;
                let mut rb = self
                    .http
                    .client()
                    .post(format!("{}{path}", self.endpoint.v1()))
                    .timeout(UPLOAD_TIMEOUT)
                    .header("X-Appwrite-Project", &self.project_id)
                    .header("X-Appwrite-Key", key.expose())
                    .header("X-SDK-Language", "cli")
                    .header(reqwest::header::ACCEPT, "application/json")
                    .multipart(form.part(part_name.to_string(), code));
                if chunks > 1 {
                    rb = rb.header(reqwest::header::CONTENT_RANGE, format!("bytes {start}-{}/{total}", end - 1));
                }
                if let Some(id) = &upload_id {
                    rb = rb.header("x-appwrite-id", id);
                }
                self.http.send(rb)
            });
            last = match resp.and_then(http::json) {
                Ok(v) => v,
                Err(e) => return Err(self.abandon(e)),
            };
            if upload_id.is_none() {
                let id = http::str_field(&last, "/$id")?;
                if chunks > 1 {
                    // From here until the last chunk the engine holds a
                    // partial upload: record it so a failure or an
                    // interrupt deletes it.
                    let url = format!("{}{path}/{}", self.endpoint.v1(), seg(&id)?);
                    let key = self.key(false)?;
                    interrupt::set(Some(interrupt::Pending { url, project: self.project_id.clone(), key }));
                }
                upload_id = Some(id);
            }
        }
        interrupt::set(None);
        Ok(last)
    }

    /// A chunk failed: deletes the partial upload the engine holds (best
    /// effort) and says so in the error.
    fn abandon(&self, mut e: ApiError) -> ApiError {
        match interrupt::cancel_pending() {
            Some(true) => e.message.push_str(" (the partial upload was canceled on the engine)"),
            Some(false) => e.message.push_str(
                " (the partial upload could not be canceled; the engine removes it after 24 h, or delete it in the \
                 console)",
            ),
            None => {}
        }
        e
    }

    fn create(&self, path: &str, body: &Value) -> Result<Created, ApiError> {
        match self.send(Method::POST, path, &[], Some(body)) {
            Ok(_) => Ok(Created::New),
            Err(e) if e.already_exists() => Ok(Created::Existed),
            Err(e) => Err(e),
        }
    }

    fn put(&self, path: &str, body: &Value) -> Result<(), ApiError> {
        self.send(Method::PUT, path, &[], Some(body)).map(drop)
    }

    /// Every item of a list route, page by page (`limit` + `cursorAfter` on
    /// `id_field`), until a page comes back empty or `total` is reached.
    pub fn list_all(&self, path: &str, field: &str, id_field: &str) -> Result<Vec<Value>, ApiError> {
        let mut out: Vec<Value> = Vec::new();
        for _ in 0..MAX_PAGES {
            let mut query = vec![("queries[]", json!({"method": "limit", "values": [PAGE]}).to_string())];
            if let Some(last) = out.last() {
                let id = last
                    .get(id_field)
                    .and_then(Value::as_str)
                    .ok_or_else(|| ApiError::unexpected(format!("{path}: an item has no \"{id_field}\"")))?;
                query.push(("queries[]", json!({"method": "cursorAfter", "values": [id]}).to_string()));
            }
            let v = http::json(self.send(Method::GET, path, &query, None)?)?;
            let page = v
                .get(field)
                .and_then(Value::as_array)
                .ok_or_else(|| ApiError::unexpected(format!("{path}: the answer has no \"{field}\" list")))?;
            if page.is_empty() {
                return Ok(out);
            }
            out.extend(page.iter().cloned());
            let total = v.get("total").and_then(Value::as_u64).and_then(|t| usize::try_from(t).ok());
            if total.is_some_and(|t| out.len() >= t) {
                return Ok(out);
            }
        }
        Err(ApiError::unexpected(format!("{path}: more than {MAX_PAGES} pages")))
    }

    fn db_path(db: &str) -> Result<String, ApiError> {
        Ok(format!("/databases/{}", seg(db)?))
    }

    fn coll_path(db: &str, coll: &str) -> Result<String, ApiError> {
        Ok(format!("/databases/{}/collections/{}", seg(db)?, seg(coll)?))
    }

    // ------------------------------------------------------------ databases

    /// The database, or `None` when it does not exist (`404`).
    pub fn get_database(&self, id: &str) -> Result<Option<Value>, ApiError> {
        match self.send(Method::GET, &Self::db_path(id)?, &[], None) {
            Ok(resp) => http::json(resp).map(Some),
            Err(e) if e.status == 404 => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn create_database(&self, db: &Database) -> Result<Created, ApiError> {
        self.create("/databases", &json!({"databaseId": db.id, "name": db.name}))
    }

    // ---------------------------------------------------------- collections

    /// Collections with their `attributes` and `indexes` inline.
    pub fn list_collections(&self, db: &str) -> Result<Vec<Value>, ApiError> {
        self.list_all(&format!("{}/collections", Self::db_path(db)?), "collections", "$id")
    }

    pub fn create_collection(&self, db: &str, c: &Collection) -> Result<Created, ApiError> {
        let mut body = collection_body(c);
        body["collectionId"] = json!(c.id);
        self.create(&format!("{}/collections", Self::db_path(db)?), &body)
    }

    /// Sets name, permissions and document security to the manifest's and
    /// sends `kept` (settings the manifest does not manage, as the project
    /// reported them) back unchanged: the engine would reset an omitted
    /// `enabled` to `true`.
    pub fn update_collection(&self, db: &str, c: &Collection, kept: &Map<String, Value>) -> Result<(), ApiError> {
        self.put(&Self::coll_path(db, &c.id)?, &with_kept(collection_body(c), kept))
    }

    // ----------------------------------------------------------- attributes

    pub fn list_attributes(&self, db: &str, coll: &str) -> Result<Vec<Value>, ApiError> {
        self.list_all(&format!("{}/attributes", Self::coll_path(db, coll)?), "attributes", "key")
    }

    /// `POST .../attributes/<type>`. The engine answers `202` and the
    /// attribute is `available` when the call returns.
    pub fn create_attribute(&self, db: &str, coll: &str, a: &Attribute) -> Result<Created, ApiError> {
        let path = format!("{}/attributes/{}", Self::coll_path(db, coll)?, a.kind.as_str());
        self.create(&path, &attribute_body(a))
    }

    // -------------------------------------------------------------- indexes

    pub fn list_indexes(&self, db: &str, coll: &str) -> Result<Vec<Value>, ApiError> {
        self.list_all(&format!("{}/indexes", Self::coll_path(db, coll)?), "indexes", "key")
    }

    pub fn create_index(&self, db: &str, coll: &str, ix: &Index) -> Result<Created, ApiError> {
        self.create(&format!("{}/indexes", Self::coll_path(db, coll)?), &index_body(ix))
    }

    // -------------------------------------------------------------- buckets

    pub fn list_buckets(&self) -> Result<Vec<Value>, ApiError> {
        self.list_all("/storage/buckets", "buckets", "$id")
    }

    pub fn create_bucket(&self, b: &Bucket) -> Result<Created, ApiError> {
        let mut body = bucket_body(b);
        body["bucketId"] = json!(b.id);
        self.create("/storage/buckets", &body)
    }

    /// Sets name, permissions, file security, size and extensions to the
    /// manifest's and sends `kept` back unchanged: the engine resets an
    /// omitted `enabled`, `antivirus` or `transformations` to `true`.
    pub fn update_bucket(&self, b: &Bucket, kept: &Map<String, Value>) -> Result<(), ApiError> {
        self.put(&format!("/storage/buckets/{}", seg(&b.id)?), &with_kept(bucket_body(b), kept))
    }

    // ---------------------------------------------------------- users, data

    /// A seed user with its generated password. `Existed` (`409
    /// user_already_exists` or `user_email_already_exists`) means the user was
    /// there before and `password` was **not** applied: callers must never
    /// show it as that user's credential.
    pub fn create_user(&self, u: &SeedUser, password: &Secret) -> Result<Created, ApiError> {
        let body = json!({"userId": u.id, "email": u.email, "password": password.expose(), "name": u.name});
        self.create("/users", &body)
    }

    /// `PUT /users/{id}/labels`: replaces the user's labels (idempotent).
    pub fn set_user_labels(&self, user_id: &str, labels: &[String]) -> Result<(), ApiError> {
        self.put(&format!("/users/{}/labels", seg(user_id)?), &json!({"labels": labels}))
    }

    /// A seed team. `Existed` (`409 team_already_exists`): the team was there
    /// before; its name is left as it is.
    pub fn create_team(&self, t: &SeedTeam) -> Result<Created, ApiError> {
        self.create("/teams", &json!({"teamId": t.id, "name": t.name}))
    }

    /// A membership of seed user `m.user_id` in team `team`. With a project
    /// key the engine confirms it at once and sends no invitation. `Existed`
    /// (`409 membership_already_confirmed`, or `membership_already_exists`
    /// when a concurrent run won): the user is already a member and its
    /// roles were **not** changed.
    pub fn create_membership(&self, team: &str, m: &SeedMember) -> Result<Created, ApiError> {
        let body = json!({"userId": m.user_id, "roles": m.roles});
        match self.send(Method::POST, &format!("/teams/{}/memberships", seg(team)?), &[], Some(&body)) {
            Ok(_) => Ok(Created::New),
            Err(e) if e.status == 409 && (e.already_exists() || e.kind == "membership_already_confirmed") => {
                Ok(Created::Existed)
            }
            Err(e) => Err(e),
        }
    }

    /// A seed document: `$id` (a string; default `unique()`) and
    /// `$permissions` (an array) are taken from the object; `$createdAt` and
    /// `$updatedAt` go into the data, where the engine lets a project key set
    /// them (demo data that looks its age); every other `$` key is dropped;
    /// the rest is data. A `$id` of another type is an error,
    /// never `unique()`: re-running the seed would duplicate the document.
    pub fn create_document(&self, db: &str, coll: &str, doc: &Value) -> Result<Created, ApiError> {
        let obj = doc
            .as_object()
            .ok_or_else(|| ApiError::local("argument_invalid", "a seed document must be a JSON object"))?;
        let invalid = |m: &str| ApiError::local("argument_invalid", m);
        let id = match obj.get("$id") {
            None => "unique()",
            Some(Value::String(id)) => id.as_str(),
            Some(_) => return Err(invalid("a seed document's \"$id\" must be a string")),
        };
        if obj.get("$permissions").is_some_and(|p| !p.is_array()) {
            return Err(invalid("a seed document's \"$permissions\" must be an array of strings"));
        }
        let data: Map<String, Value> = obj
            .iter()
            .filter(|(k, _)| !k.starts_with('$') || SEED_DATES.contains(&k.as_str()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let mut body = json!({"documentId": id, "data": data});
        if let Some(p) = obj.get("$permissions") {
            body["permissions"] = p.clone();
        }
        self.create(&format!("{}/documents", Self::coll_path(db, coll)?), &body)
    }
}

/// System dates a seed document may carry (a project key may set them).
pub const SEED_DATES: [&str; 2] = ["$createdAt", "$updatedAt"];

/// `body` plus every `kept` setting; the manifest's own fields win.
fn with_kept(mut body: Value, kept: &Map<String, Value>) -> Value {
    if let Some(obj) = body.as_object_mut() {
        for (k, v) in kept {
            if k == "enabled" || !obj.contains_key(k) {
                obj.insert(k.clone(), v.clone());
            }
        }
    }
    body
}

fn collection_body(c: &Collection) -> Value {
    json!({"name": c.name, "permissions": c.permissions, "documentSecurity": c.document_security, "enabled": true})
}

fn attribute_body(a: &Attribute) -> Value {
    let mut b = json!({"key": a.key, "required": a.required, "array": a.array});
    if let Some(size) = a.size {
        b["size"] = json!(size);
    }
    if let Some(d) = a.default.as_ref().filter(|d| !d.is_null()) {
        b["default"] = d.clone();
    }
    if let Some(min) = &a.min {
        b["min"] = Value::Number(min.clone());
    }
    if let Some(max) = &a.max {
        b["max"] = Value::Number(max.clone());
    }
    if a.kind == AttrType::Enum {
        b["elements"] = json!(a.elements);
    }
    b
}

fn index_body(ix: &Index) -> Value {
    let kind = match ix.kind {
        IndexType::Key => "key",
        IndexType::Unique => "unique",
        IndexType::Fulltext => "fulltext",
    };
    let mut b = json!({"key": ix.key, "type": kind, "attributes": ix.attributes});
    if !ix.orders.is_empty() {
        let orders: Vec<&str> = ix.orders.iter().map(|o| if *o == Order::Asc { "ASC" } else { "DESC" }).collect();
        b["orders"] = json!(orders);
    }
    b
}

fn bucket_body(b: &Bucket) -> Value {
    json!({
        "name": b.name,
        "permissions": b.permissions,
        "fileSecurity": b.file_security,
        "enabled": true,
        "maximumFileSize": b.maximum_file_size,
        "allowedFileExtensions": b.allowed_file_extensions,
    })
}
