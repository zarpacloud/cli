//! `zarpa env generate NAME [--kind <kind>] [--site <id> | --function <id>]
//! [--scopes a,b] [--public-name NAME_PUBLIC] [--overwrite [--yes]] [--json]`:
//! the engine makes the value and keeps it; the CLI never sees it. Only the
//! name, kind, length, fingerprint and dates are printed, `--json` alike.
//!
//! The kind defaults to the variable's `generate` in zarpa.json. A name
//! that shares its value (`sameAs`) is generated once for its whole group
//! (`also`). An existing value is replaced only with `--overwrite`, which
//! a person confirms by typing the name (or `--yes`); an agent's request
//! waits for a person's approval on the engine.
use super::env::EnvArgs;
use super::env_input::confirm_overwrite;
use super::env_targets::{ensure_target, targets_for};
use super::{Failure, runtime, usage};
use crate::exit;
use crate::manifest::{Builtin, GEN_KINDS, Gen, Manifest, key_scopes};
use crate::project::ProjectApi;
use crate::term;
use crate::vars::{self, GenAnswer, GenRequest, Target};
use serde_json::{Value, json};
use std::io::{Read, Write};

/// `zarpa env generate` flags beyond the target.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GenerateOpts {
    pub name: String,
    /// `--kind`; default: the declared `generate`.
    pub kind: Option<String>,
    /// `--scopes a,b` (apikey only).
    pub scopes: Option<String>,
    /// `--public-name` (keypairs only).
    pub public_name: Option<String>,
    pub overwrite: bool,
    /// `--yes`: no typed confirmation for `--overwrite`.
    pub yes: bool,
}

/// The engine's key rule for a name on `t`.
fn refuse_name(t: &Target, name: &str) -> Result<(), Failure> {
    let refusal = match t {
        Target::Site(_) => crate::manifest::site_var_key_refusal(name),
        Target::Function(_) => crate::manifest::engine_var_key_refusal(name),
    };
    match refusal {
        Some(why) => Err(usage(crate::manifest::reserved_var_message(&term::line(name), &why))),
        None => Ok(()),
    }
}

/// Kind and scopes from the flags, else from the declared variable.
fn kind_and_scopes(m: &Manifest, t: &Target, g: &GenerateOpts) -> Result<(Gen, Vec<String>), Failure> {
    let name = term::line(&g.name);
    let declared = vars::declared(m).into_iter().find(|(dt, v)| dt == t && v.name == g.name).map(|(_, v)| v.clone());
    // `from: "serverKey"` is the app's own key, with the scopes of `serverKey`.
    let own_key = m
        .server_key
        .as_ref()
        .filter(|_| declared.as_ref().is_some_and(|v| v.generate.is_none() && v.from == Some(Builtin::ServerKey)));
    let kind = match (&g.kind, declared.as_ref().and_then(|v| v.generate).or(own_key.map(|_| Gen::ApiKey))) {
        (Some(k), _) => k.parse::<Gen>().map_err(|e| usage(term::line(&e)))?,
        (None, Some(k)) => k,
        (None, None) => {
            return Err(usage(format!(
                "{name} is not declared with \"generate\" in zarpa.json: pass --kind ({GEN_KINDS})"
            )));
        }
    };
    let scopes = match (&g.scopes, declared.and_then(|v| v.scopes).or(own_key.map(|k| k.scopes.clone()))) {
        (Some(raw), _) => key_scopes::parse_list(raw).map_err(usage)?,
        (None, Some(s)) => s,
        (None, None) => Vec::new(),
    };
    match (kind, scopes.is_empty()) {
        (Gen::ApiKey, true) => Err(usage(format!(
            "an API key needs its scopes: pass --scopes (the fewest the app needs, for example documents.read) or \
             declare \"scopes\" for {name} in zarpa.json"
        ))),
        (Gen::ApiKey, false) => Ok((kind, scopes)),
        (_, false) if g.scopes.is_some() => Err(usage("--scopes goes with --kind apikey only")),
        _ => Ok((kind, Vec::new())),
    }
}

pub(super) fn run(
    args: &EnvArgs,
    g: &GenerateOpts,
    m: &Manifest,
    api: &ProjectApi,
    input: &mut dyn Read,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<i32, Failure> {
    let io = |e: std::io::Error| runtime(e);
    let targets: Vec<Target> = targets_for(m, args, &g.name)?.into_iter().map(|(t, _)| t).collect();
    let Some((root, also)) = targets.split_first() else { return Err(usage("no target for this variable")) };
    for t in &targets {
        refuse_name(t, &g.name)?;
    }
    let (kind, scopes) = kind_and_scopes(m, root, g)?;
    if !also.is_empty() && !kind.shareable() {
        return Err(usage(format!(
            "{} shares its value with other variables (sameAs), and a {kind} cannot be shared",
            term::line(&g.name)
        )));
    }
    let public_name = match (&g.public_name, kind.is_keypair()) {
        (Some(p), true) => {
            refuse_name(root, p)?;
            Some(p.as_str())
        }
        (Some(_), false) => return Err(usage("--public-name goes with keypairs (ed25519, rsa:<bits>) only")),
        (None, _) => None,
    };
    if g.overwrite {
        confirm_overwrite(args, &term::line(&g.name), g.yes, input, err)?;
    }
    for t in &targets {
        ensure_target(api, m, t)?;
    }
    let also: Vec<(Target, String)> = also.iter().map(|t| (t.clone(), g.name.clone())).collect();
    let req = GenRequest {
        target: root,
        key: &g.name,
        kind,
        overwrite: g.overwrite,
        scopes: &scopes,
        public_key: public_name,
        also: &also,
    };
    let name = term::line(&g.name);
    let answer = match vars::generate_on_engine(api, &req) {
        Ok(a) => a,
        Err(e) if e.status == 409 && e.kind == "variable_already_exists" => {
            return Err(Failure(
                exit::RUNTIME,
                format!(
                    "{name} already has a value on {} and it is never replaced unless asked: run zarpa env generate \
                     {name} --overwrite to replace it (apps using the current value stop working)",
                    root.label()
                ),
            ));
        }
        Err(e) => return Err(super::hosting::engine(&root.label(), &e)),
    };
    let summary = match answer {
        GenAnswer::Unsupported => {
            return Err(Failure(
                exit::RUNTIME,
                format!(
                    "this Zarpa server is too old to generate {kind}; update it or set the value with zarpa env set \
                     {name} {}",
                    root.flag()
                ),
            ));
        }
        GenAnswer::Approval { id, url } => json!({"ok": true, "name": g.name, "target": root.label(),
            "status": "approval", "kind": kind.kind(), "approvalId": id, "approvalUrl": url}),
        GenAnswer::Created(made) => {
            let mut v = json!({"ok": true, "name": g.name, "target": root.label(),
                "status": if made.regenerated { "regenerated" } else { "created" },
                "kind": if made.kind.is_empty() { kind.kind() } else { made.kind },
                "length": made.length, "fingerprint": made.fingerprint, "createdAt": made.created_at,
                "also": also.iter().map(|(t, n)| json!({"target": t.label(), "name": n})).collect::<Vec<_>>()});
            if let Some(p) = made.public_key {
                v["publicKey"] = json!({"name": p});
            }
            if let Some((id, scopes)) = made.api_key {
                v["apiKey"] = json!({"id": id, "scopes": scopes});
            }
            v
        }
    };
    if args.json {
        writeln!(out, "{summary}").map_err(io)?;
    } else {
        for line in describe(&summary) {
            writeln!(out, "{}", term::line(&line)).map_err(io)?;
        }
    }
    Ok(exit::OK)
}

/// The lines a person reads: never a value (the summary holds none).
fn describe(v: &Value) -> Vec<String> {
    let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
    let (name, target) = (s("name"), s("target"));
    if s("status") == "approval" {
        let mut lines = vec![format!(
            "{name} on {target}: waits for a person's approval ({}); the value is made once it is approved",
            s("approvalId")
        )];
        if let Some(url) = v["approvalUrl"].as_str() {
            lines.push(format!("  approve it at {url}"));
        }
        return lines;
    }
    let fp = v["fingerprint"].as_str().unwrap_or("unknown");
    let mut lines = vec![format!(
        "{name} {} on {target}: kind {}, length {}, fingerprint {fp}, created {}",
        s("status"),
        s("kind"),
        v["length"].as_u64().unwrap_or(0),
        s("createdAt")
    )];
    for a in v["also"].as_array().into_iter().flatten() {
        lines.push(format!(
            "  same value on {} ({})",
            a["target"].as_str().unwrap_or(""),
            a["name"].as_str().unwrap_or("")
        ));
    }
    if let Some(p) = v["publicKey"]["name"].as_str() {
        lines.push(format!("  public key in {p} (not secret)"));
    }
    if let Some(id) = v["apiKey"]["id"].as_str() {
        let scopes: Vec<&str> =
            v["apiKey"]["scopes"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        lines.push(format!("  API key {id}, scopes {}", scopes.join(", ")));
    }
    lines
}
