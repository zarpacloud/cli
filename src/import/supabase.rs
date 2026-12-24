//! Import from Supabase through a database URL the person provides
//! (`SUPABASE_DB_URL`, a hidden prompt or stdin; never an argument).
//!
//! The connection is read-only: every session sets
//! `default_transaction_read_only` and reads run in `READ ONLY`
//! transactions, so even a URL with write rights cannot change the source.
//! TLS uses the public roots plus an optional CA file (`--ca`; Supabase
//! signs its database certificates with its own CA).
//!
//! - `users`: `auth.users` with their bcrypt hashes (`/users/bcrypt`),
//!   verification from `email_confirmed_at`, blocked from `banned_until`.
//! - `tables`: every table of the `public` schema becomes a collection with
//!   attributes inferred from the column types, and its rows documents.
//!   The primary key becomes `$id` when it is a valid id, else a mapped id
//!   (reported). Columns of types Zarpa cannot hold are reported.
//! - RLS policies are listed as a checklist: they are not translated.
use super::state::{State, add_checksum};
use super::tally;
use super::users::{HashPhones, phone as keep_phone};
use crate::manifest::{AttrType, Attribute, Collection, Database, STRING_SIZE_MAX};
use crate::project::ProjectApi;
use crate::term;
use anyhow::{Context, bail};
use postgres::{Client, Config, NoTls};
use regex::Regex;
use serde_json::{Map, Value, json};
use std::io::Write;
use std::path::Path;
use std::sync::LazyLock;

/// Where the URL may come from.
pub const URL_ENV: &str = "SUPABASE_DB_URL";
/// The database the tables go into.
pub const DATABASE_ID: &str = "main";
/// Rows read per query.
pub const PAGE: i64 = 100;
pub const PHASES: [&str; 2] = ["users", "tables"];

static CUSTOM_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,35}$").expect("id regex"));

/// Opens a read-only session. `ca` adds a PEM root (Supabase's CA).
pub fn connect(url: &str, ca: Option<&Path>) -> anyhow::Result<Client> {
    let mut config: Config = url.parse().map_err(|_| anyhow::anyhow!("the database URL is not a Postgres URL"))?;
    config.options("-c default_transaction_read_only=on");
    let mut roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    if let Some(path) = ca {
        use rustls_pki_types::pem::PemObject;
        for cert in rustls_pki_types::CertificateDer::pem_file_iter(path)
            .with_context(|| format!("cannot read the CA file {}", path.display()))?
        {
            roots.add(cert.context("the CA file holds an invalid certificate")?).context("adding the CA")?;
        }
    }
    let tls_config = rustls::ClientConfig::builder().with_root_certificates(roots).with_no_client_auth();
    let tls = tokio_postgres_rustls::MakeRustlsConnect::new(tls_config);
    let client = match config.get_ssl_mode() {
        postgres::config::SslMode::Disable => config.connect(NoTls),
        _ => config.connect(tls),
    };
    // The driver's error can quote the URL's host; never its password.
    client.map_err(|e| {
        anyhow::anyhow!(
            "cannot connect to the database: {}",
            e.as_db_error().map_or_else(|| short(&e), |d| d.message().to_string())
        )
    })
}

fn short(e: &postgres::Error) -> String {
    let s = e.to_string();
    s.split(':').next().unwrap_or(&s).to_string()
}

/// One column of a public table.
#[derive(Debug, Clone)]
pub struct Column {
    pub name: String,
    pub udt: String,
    pub nullable: bool,
    pub max_len: Option<i32>,
}

/// A public table and its primary key column.
#[derive(Debug, Clone)]
pub struct Table {
    pub name: String,
    pub pk: Option<String>,
    pub columns: Vec<Column>,
}

pub fn tables(c: &mut Client) -> anyhow::Result<Vec<Table>> {
    let mut tx = c.build_transaction().read_only(true).start()?;
    let names: Vec<String> = tx
        .query("SELECT table_name::text FROM information_schema.tables WHERE table_schema = 'public' AND table_type = 'BASE TABLE' ORDER BY 1", &[])?
        .iter()
        .map(|r| r.get(0))
        .collect();
    let mut out = Vec::new();
    for name in names {
        let columns = tx
            .query(
                "SELECT column_name::text, udt_name::text, is_nullable = 'YES', character_maximum_length::int
                 FROM information_schema.columns WHERE table_schema = 'public' AND table_name = $1 ORDER BY ordinal_position",
                &[&name],
            )?
            .iter()
            .map(|r| Column { name: r.get(0), udt: r.get(1), nullable: r.get(2), max_len: r.get(3) })
            .collect();
        let pk: Option<String> = tx
            .query(
                "SELECT a.attname::text FROM pg_index i JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = ANY(i.indkey)
                 WHERE i.indrelid = ('public.' || quote_ident($1))::regclass AND i.indisprimary",
                &[&name],
            )?
            .iter()
            .map(|r| r.get::<_, String>(0))
            .next();
        out.push(Table { name, pk, columns });
    }
    tx.commit()?;
    Ok(out)
}

/// The attribute for a column, or why it cannot be one.
pub fn attribute(col: &Column) -> Result<Attribute, String> {
    let (base, array) = match col.udt.strip_prefix('_') {
        Some(b) => (b, true),
        None => (col.udt.as_str(), false),
    };
    let string = |size: i64| (AttrType::String, Some(size));
    let (kind, size) = match base {
        "text" | "citext" | "name" => string(STRING_SIZE_MAX),
        "varchar" | "bpchar" => string(col.max_len.map_or(STRING_SIZE_MAX, i64::from).min(STRING_SIZE_MAX)),
        "uuid" => string(36),
        "json" | "jsonb" => string(STRING_SIZE_MAX),
        "int2" | "int4" | "int8" => (AttrType::Integer, None),
        "float4" | "float8" | "numeric" => (AttrType::Float, None),
        "bool" => (AttrType::Boolean, None),
        "timestamp" | "timestamptz" | "date" => (AttrType::Datetime, None),
        other => return Err(format!("type {other} has no Zarpa attribute")),
    };
    if !CUSTOM_ID.is_match(&col.name) {
        return Err("its name is not a valid attribute key".into());
    }
    Ok(Attribute {
        key: col.name.clone(),
        kind,
        required: false,
        array,
        size,
        default: None,
        min: None,
        max: None,
        elements: Vec::new(),
    })
}

/// The document id for a primary key value: itself when valid, else a
/// mapped id (prefix `m` + 20 hex of its SHA-256).
pub fn document_id(raw: &str) -> (String, bool) {
    if CUSTOM_ID.is_match(raw) {
        return (raw.to_string(), false);
    }
    use sha2::{Digest, Sha256};
    let h: String = Sha256::digest(raw.as_bytes()).iter().take(10).map(|b| format!("{b:02x}")).collect();
    (format!("m{h}"), true)
}

/// RLS policies of the public schema, as checklist lines.
pub fn policies(c: &mut Client) -> anyhow::Result<Vec<String>> {
    let mut tx = c.build_transaction().read_only(true).start()?;
    let rows = tx.query(
        "SELECT tablename::text, policyname::text, cmd::text, array_to_string(roles, ',')::text, coalesce(qual, '')::text
         FROM pg_policies WHERE schemaname = 'public' ORDER BY 1, 2",
        &[],
    )?;
    tx.commit()?;
    Ok(rows
        .iter()
        .map(|r| {
            let (t, p, cmd, roles, q): (String, String, String, String, String) = (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4));
            format!("table {t}: policy \"{p}\" ({cmd} for {roles}) using {q}: express it as collection and document permissions")
        })
        .collect())
}

/// Counts for the dry run: `(users, [(table, rows)])`.
pub fn inventory(c: &mut Client, phases: &[&str]) -> anyhow::Result<(i64, Vec<(String, i64)>)> {
    let mut tx = c.build_transaction().read_only(true).start()?;
    let users = if phases.contains(&"users") {
        tx.query_one("SELECT count(*) FROM auth.users", &[]).map(|r| r.get::<_, i64>(0)).unwrap_or(0)
    } else {
        0
    };
    tx.commit()?;
    let mut counts = Vec::new();
    if phases.contains(&"tables") {
        for t in tables(c)? {
            let mut tx = c.build_transaction().read_only(true).start()?;
            let n: i64 = tx.query_one(&format!("SELECT count(*) FROM public.{}", ident(&t.name)), &[])?.get(0);
            tx.commit()?;
            counts.push((t.name, n));
        }
    }
    Ok((users, counts))
}

/// A quoted SQL identifier.
fn ident(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

pub fn run(
    src: &mut Client,
    dst: &ProjectApi,
    dir: &Path,
    state: &mut State,
    phases: &[&str],
    out: &mut dyn Write,
) -> anyhow::Result<()> {
    for phase in phases {
        if state.done.contains(*phase) {
            writeln!(out, "{phase}: done in an earlier run")?;
            continue;
        }
        match *phase {
            "users" => users(src, dst, dir, state)?,
            "tables" => tables_phase(src, dst, dir, state)?,
            _ => {}
        }
        state.done.insert((*phase).to_string());
        state.save(dir)?;
        writeln!(out, "{phase}: done")?;
    }
    for line in policies(src)? {
        if !state.checklist.contains(&line) {
            state.checklist.push(line);
        }
    }
    Ok(())
}

fn users(src: &mut Client, dst: &ProjectApi, dir: &Path, state: &mut State) -> anyhow::Result<()> {
    let hash_phones = HashPhones::default();
    loop {
        let offset: i64 = state.cursors.get("users").and_then(|c| c.parse().ok()).unwrap_or(0);
        let mut tx = src.build_transaction().read_only(true).start()?;
        let rows = tx.query(
            "SELECT id::text, coalesce(email, ''), coalesce(encrypted_password, ''), coalesce(phone, ''),
                    email_confirmed_at IS NOT NULL, coalesce(banned_until > now(), false),
                    coalesce(raw_user_meta_data->>'full_name', raw_user_meta_data->>'name', ''), coalesce(created_at::text, '')
             FROM auth.users ORDER BY created_at, id LIMIT $1 OFFSET $2",
            &[&PAGE, &offset],
        )?;
        tx.commit()?;
        for r in &rows {
            let (id, email, hash, phone): (String, String, String, String) = (r.get(0), r.get(1), r.get(2), r.get(3));
            let (verified, banned, name, created): (bool, bool, String, String) =
                (r.get(4), r.get(5), r.get(6), r.get(7));
            state.count("users").read += 1;
            add_checksum(state.count("users"), format!("{id}|{created}").as_bytes());
            let mut body = json!({"userId": id});
            if !email.is_empty() {
                body["email"] = json!(email);
            }
            if !name.is_empty() {
                body["name"] = json!(name.chars().take(128).collect::<String>());
            }
            if !phone.is_empty() {
                body["phone"] = json!(format!("+{}", phone.trim_start_matches('+')));
            }
            let route = if hash.starts_with("$2") {
                body["password"] = json!(hash);
                "/users/bcrypt"
            } else {
                "/users"
            };
            let created_now = dst.create_at(route, &body);
            let new = matches!(created_now, Ok(crate::project::Created::New));
            if tally(state, "users", created_now, &format!("user {id}"))? && new {
                let path = format!("/users/{}", crate::console::seg(&id)?);
                let extra = |m, p: String, b: Value| dst.call(m, &p, &b).map(drop);
                let r1 = if verified {
                    extra(
                        crate::project::Method::PATCH,
                        format!("{path}/verification"),
                        json!({"emailVerification": true}),
                    )
                } else {
                    Ok(())
                };
                let r2 = if banned {
                    extra(crate::project::Method::PATCH, format!("{path}/status"), json!({"status": false}))
                } else {
                    Ok(())
                };
                if let Err(e) = r1.and(r2) {
                    let reason = super::target_failure(&e)?;
                    state.fail(format!("user {id} (verification or status)"), reason);
                }
                if !phone.is_empty()
                    && let Err(e) = keep_phone(dst, &path, route != "/users", false, &hash_phones)
                {
                    state.fail(format!("user {id} (phone)"), super::target_failure(&e)?);
                }
            }
        }
        let next = offset + i64::try_from(rows.len()).unwrap_or(0);
        state.cursors.insert("users".into(), next.to_string());
        state.save(dir)?;
        if (rows.len() as i64) < PAGE {
            return Ok(());
        }
    }
}

fn tables_phase(src: &mut Client, dst: &ProjectApi, dir: &Path, state: &mut State) -> anyhow::Result<()> {
    tally(
        state,
        "databases",
        dst.create_database(&Database { id: DATABASE_ID.into(), name: "Main".into() }),
        "database main",
    )?;
    for t in tables(src)? {
        if !CUSTOM_ID.is_match(&t.name) {
            state.fail(format!("table {}", t.name), "its name is not a valid collection id");
            continue;
        }
        let mut attrs = Vec::new();
        for col in t.columns.iter().filter(|c| Some(&c.name) != t.pk.as_ref()) {
            match attribute(col) {
                Ok(a) => attrs.push(a),
                Err(why) => state.fail(format!("column {}.{}", t.name, col.name), why),
            }
        }
        let c = Collection {
            id: t.name.clone(),
            name: t.name.clone(),
            public: false,
            // Only server keys reach it until permissions are set: the RLS
            // checklist says what each policy allowed.
            document_security: false,
            permissions: Vec::new(),
            attributes: attrs.clone(),
            indexes: Vec::new(),
        };
        let item = format!("collection {}", t.name);
        if !tally(state, "collections", dst.create_collection(DATABASE_ID, &c), &item)? {
            continue;
        }
        for a in &attrs {
            tally(state, "attributes", dst.create_attribute(DATABASE_ID, &t.name, a), &format!("{item}.{}", a.key))?;
        }
        rows(src, dst, dir, state, &t, &attrs)?;
    }
    Ok(())
}

fn rows(
    src: &mut Client,
    dst: &ProjectApi,
    dir: &Path,
    state: &mut State,
    t: &Table,
    attrs: &[Attribute],
) -> anyhow::Result<()> {
    let key = format!("rows/{}", t.name);
    let order = t.pk.as_deref().map_or_else(|| "ctid".to_string(), ident);
    loop {
        let offset: i64 = state.cursors.get(&key).and_then(|c| c.parse().ok()).unwrap_or(0);
        let mut tx = src.build_transaction().read_only(true).start()?;
        let q =
            format!("SELECT row_to_json(t)::text FROM public.{} t ORDER BY {order} LIMIT $1 OFFSET $2", ident(&t.name));
        let page: Vec<String> = tx.query(&q, &[&PAGE, &offset])?.iter().map(|r| r.get(0)).collect();
        tx.commit()?;
        for raw in &page {
            let row: Map<String, Value> = serde_json::from_str(raw).context("reading a row")?;
            state.count(&key).read += 1;
            add_checksum(state.count(&key), raw.as_bytes());
            let pk_value = t.pk.as_ref().and_then(|k| row.get(k)).map(|v| match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            });
            let (doc_id, mapped) = match &pk_value {
                Some(v) => document_id(v),
                None => ("unique()".into(), false),
            };
            if mapped {
                let note = format!(
                    "row {}: primary key {} is not a valid id; it became {doc_id}",
                    t.name,
                    term::line(&pk_value.clone().unwrap_or_default())
                );
                if state.checklist.len() < super::state::MAX_FAILURES {
                    state.checklist.push(note);
                }
            }
            let mut doc = Map::new();
            doc.insert("$id".into(), json!(doc_id));
            for a in attrs {
                let Some(v) = row.get(&a.key).filter(|v| !v.is_null()) else { continue };
                let v = match (a.kind, v) {
                    (AttrType::String, Value::Object(_) | Value::Array(_)) if !a.array => json!(v.to_string()),
                    (AttrType::String, Value::Number(n)) => json!(n.to_string()),
                    _ => v.clone(),
                };
                doc.insert(a.key.clone(), v);
            }
            let item = format!("row {}/{doc_id}", t.name);
            tally(state, &key, dst.create_document(DATABASE_ID, &t.name, &Value::Object(doc)), &item)?;
        }
        let next = offset + i64::try_from(page.len()).unwrap_or(0);
        state.cursors.insert(key.clone(), next.to_string());
        state.save(dir)?;
        if (page.len() as i64) < PAGE {
            return Ok(());
        }
    }
}

/// Refuses a URL whose user cannot be read, so the person knows before
/// anything is copied; never echoes the URL.
pub fn check_url(url: &str) -> anyhow::Result<()> {
    if !(url.starts_with("postgres://") || url.starts_with("postgresql://")) {
        bail!(
            "the database URL must start with postgresql:// (Supabase: Project settings → Database → Connection string)"
        );
    }
    Ok(())
}

pub fn print_inventory(
    users: i64,
    tables: &[(String, i64)],
    phases: &[&str],
    out: &mut dyn Write,
) -> std::io::Result<()> {
    writeln!(out, "The import would copy ({}):", phases.join(", "))?;
    if phases.contains(&"users") {
        writeln!(out, "  {users} user(s), with their bcrypt password hashes")?;
    }
    for (t, n) in tables {
        writeln!(out, "  table {} → collection {}: {n} row(s)", term::line(t), term::line(t))?;
    }
    Ok(())
}
