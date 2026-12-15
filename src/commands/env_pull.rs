//! `zarpa env pull [--with-project]`: the site's non-secret values into
//! `.env.local`, keeping every other line of the file. `--with-project`
//! also writes where the app talks to (`ZARPA_ENDPOINT`, `ZARPA_PROJECT_ID`
//! and the SDK's `NEXT_PUBLIC_ZARPA_ENDPOINT`, `NEXT_PUBLIC_ZARPA_PROJECT`),
//! none of them secret. Secret values never leave the engine.
use super::env::EnvArgs;
use super::{Failure, runtime, usage};
use crate::envfile;
use crate::manifest::Manifest;
use crate::project::ProjectApi;
use crate::vars::{self, Target};
use serde_json::json;
use std::io::Write;

/// The names `--with-project` writes, in order.
pub const PROJECT_VARS: [&str; 4] =
    ["ZARPA_ENDPOINT", "ZARPA_PROJECT_ID", "NEXT_PUBLIC_ZARPA_ENDPOINT", "NEXT_PUBLIC_ZARPA_PROJECT"];

/// The engine and project as `--with-project` writes them: the engine's
/// base URL (what the CLI's `ZARPA_ENDPOINT` takes), the project id, and
/// the SDK's `<base>/v1` and project id.
pub fn project_values(api: &ProjectApi) -> Vec<(String, String)> {
    let (base, project) = (api.endpoint().base().to_string(), api.project_id().to_string());
    let values = [base, project.clone(), api.endpoint().v1(), project];
    PROJECT_VARS.iter().zip(values).map(|(k, v)| (k.to_string(), v)).collect()
}

pub(super) fn pull(
    args: &EnvArgs,
    m: &Manifest,
    api: &ProjectApi,
    with_project: bool,
    out: &mut dyn Write,
) -> Result<(), Failure> {
    let io = |e: std::io::Error| runtime(e);
    let mut pairs: Vec<(String, String)> = Vec::new();
    match &m.site {
        Some(site) => {
            let t = Target::Site(site.id.clone());
            let list = vars::list(api, &t).map_err(|e| super::hosting::engine(&t.label(), &e))?;
            pairs.extend(
                list.unwrap_or_default().into_iter().filter(|e| !e.secret).filter_map(|e| e.value.map(|v| (e.key, v))),
            );
        }
        None if with_project => {}
        None => return Err(usage("zarpa.json declares no site")),
    }
    let n = pairs.len();
    if with_project {
        // The project's own ids win over a site variable of the same name.
        let project = project_values(api);
        pairs.retain(|(k, _)| !PROJECT_VARS.contains(&k.as_str()));
        pairs.extend(project);
    }
    envfile::merge_env_local(&args.dir, &pairs).map_err(|e| runtime(format!("{e:#}")))?;
    if args.json {
        let names: Vec<&str> = pairs.iter().map(|(k, _)| k.as_str()).collect();
        writeln!(out, "{}", json!({"ok": true, "file": envfile::ENV_LOCAL, "names": names})).map_err(io)?;
    } else {
        writeln!(out, "{n} public variable(s) written to {}; secret values stay on the engine", envfile::ENV_LOCAL)
            .map_err(io)?;
        if with_project {
            writeln!(out, "the project's endpoint and id written too: {}", PROJECT_VARS.join(", ")).map_err(io)?;
        }
    }
    Ok(())
}
