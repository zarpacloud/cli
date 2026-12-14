//! Where a `zarpa env` variable lives: the flag's target, else every
//! declared target of its `sameAs` group, else the site; and creating a
//! declared site or function that does not exist yet.
use super::env::EnvArgs;
use super::{Failure, runtime, usage};
use crate::exit;
use crate::manifest::Manifest;
use crate::project::ProjectApi;
use crate::term;
use crate::vars::{self, Target};

/// The targets a name belongs to: the flag's, else every declared target
/// of its `sameAs` group, else the site.
pub(super) fn targets_for(m: &Manifest, args: &EnvArgs, name: &str) -> Result<Vec<(Target, bool)>, Failure> {
    if let Some(s) = &args.site {
        return Ok(vec![(Target::Site(s.clone()), secret_of(m, &Target::Site(s.clone()), name))]);
    }
    if let Some(f) = &args.function {
        return Ok(vec![(Target::Function(f.clone()), secret_of(m, &Target::Function(f.clone()), name))]);
    }
    for group in vars::groups(m) {
        if group.iter().any(|(_, v)| v.name == name) {
            return Ok(group.into_iter().map(|(t, v)| (t, v.is_secret())).collect());
        }
    }
    match &m.site {
        Some(s) => Ok(vec![(Target::Site(s.id.clone()), true)]),
        None => Err(usage(format!(
            "{} is not declared in zarpa.json: name the target with --site <id> or --function <id>",
            term::line(name)
        ))),
    }
}

/// The declared `secret` flag (true for an undeclared name).
pub(super) fn secret_of(m: &Manifest, t: &Target, name: &str) -> bool {
    vars::declared(m).into_iter().find(|(dt, v)| dt == t && v.name == name).is_none_or(|(_, v)| v.is_secret())
}

/// Variables need their site or function: a declared one that does not
/// exist yet is created with its zarpa.json settings (no deployment).
pub(super) fn ensure_target(api: &ProjectApi, m: &Manifest, t: &Target) -> Result<(), Failure> {
    let path = t.path().map_err(runtime)?;
    let parent = path.trim_end_matches("/variables");
    if api.get_opt(parent).map_err(|e| super::hosting::engine(&t.label(), &e))?.is_some() {
        return Ok(());
    }
    match t {
        Target::Site(id) => {
            let site = m.site.as_ref().filter(|s| &s.id == id).ok_or_else(|| {
                usage(format!("site {} does not exist and zarpa.json does not declare it", term::line(id)))
            })?;
            super::site::upsert(api, site, parent)?;
        }
        Target::Function(id) => {
            let f = m.functions.iter().find(|f| &f.id == id).ok_or_else(|| {
                usage(format!("function {} does not exist and zarpa.json does not declare it", term::line(id)))
            })?;
            if let super::functions::Upsert::Approval(a) = super::functions::upsert(api, f, parent)? {
                return Err(Failure(
                    exit::RUNTIME,
                    format!(
                        "function {} waits for approval {} before its variables can be set",
                        term::line(id),
                        term::line(&a)
                    ),
                ));
            }
        }
    }
    Ok(())
}
