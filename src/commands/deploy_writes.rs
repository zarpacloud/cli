//! The variable writes of `zarpa deploy`: values set as resolved, and new
//! generated groups made by the engine (one request per group, the other
//! members in `also`) as soon as every member's site or function exists.
//! An existing value is never replaced (`overwrite: false`). An engine
//! without the generate route gets the CLI's own value for the legacy
//! kinds (`hex32`, `base64url32`) and the app's server key, and a clear
//! failure for the rest.
//! Only names, states and fingerprints are printed: never a value.
use super::{Failure, hosting, runtime};
use crate::exit;
use crate::manifest::Gen;
use crate::term;
use crate::vars::{self, GenAnswer, GenGroup, GenRequest, Known, Resolution, Target, ToSet, VarValue, Written};
use std::io::Write;

/// What happened to a generated group.
#[derive(Debug, Clone, PartialEq, Eq)]
enum State {
    /// A member's site or function does not exist yet.
    Waiting,
    /// Generated (or kept, set meanwhile) on the engine.
    Done,
    /// Waits for a person's approval (its id, and its console link).
    Approval(String, Option<String>),
}

/// The resolved writes of one deploy.
pub(crate) struct VarWrites {
    pub(crate) to_set: Vec<ToSet>,
    groups: Vec<(GenGroup, State)>,
    /// Targets that exist: listed before the deploy, or created by it.
    ready: Vec<Target>,
}

impl VarWrites {
    /// `existing`: the targets the engine had when the variables were listed.
    pub(crate) fn new(r: Resolution, existing: Vec<Target>) -> VarWrites {
        let groups = r.generate.into_iter().map(|g| (g, State::Waiting)).collect();
        VarWrites { to_set: r.to_set, groups, ready: existing }
    }

    /// Whether a variable takes the site's address.
    pub(crate) fn wants_site_url(&self) -> bool {
        self.to_set.iter().any(|s| s.value == VarValue::SiteUrl)
    }

    /// Every target something is written to.
    pub(crate) fn targets(&self) -> Vec<Target> {
        let mut out: Vec<Target> = Vec::new();
        let all = self
            .to_set
            .iter()
            .map(|s| &s.target)
            .chain(self.groups.iter().flat_map(|(g, _)| g.members.iter().map(|m| &m.0)));
        for t in all {
            if !out.contains(t) {
                out.push(t.clone());
            }
        }
        out
    }

    /// Whether a waiting group has a member on `t`, which does not exist yet.
    pub(crate) fn waits_on(&self, t: &Target) -> bool {
        !self.ready.contains(t)
            && self.groups.iter().any(|(g, s)| *s == State::Waiting && g.members.iter().any(|(mt, _)| mt == t))
    }

    /// `t` exists now (created early by this deploy).
    pub(crate) fn mark_ready(&mut self, t: Target) {
        if !self.ready.contains(&t) {
            self.ready.push(t);
        }
    }

    /// A member of a generated group: written only through its group.
    fn generated(&self, t: &Target, name: &str) -> bool {
        self.groups.iter().any(|(g, _)| g.members.iter().any(|(mt, mn)| mt == t && mn == name))
    }

    /// Whether the CLI has its own value for `g`, for an engine without the
    /// generate route.
    fn has_fallback(&self, g: &GenGroup) -> bool {
        self.to_set.iter().any(|s| g.members.iter().any(|(t, n)| *t == s.target && *n == s.name))
    }

    /// Generates every waiting group whose targets all exist now.
    pub(crate) fn generate_ready(
        &mut self,
        api: &crate::project::ProjectApi,
        known: &mut dyn Known,
        out: &mut dyn Write,
    ) -> Result<(), Failure> {
        for i in 0..self.groups.len() {
            let (g, state) = &self.groups[i];
            if *state != State::Waiting || !g.members.iter().all(|(t, _)| self.ready.contains(t)) {
                continue;
            }
            let state = self.generate(api, &g.clone(), known, out)?;
            self.groups[i].1 = state;
        }
        Ok(())
    }

    fn generate(
        &self,
        api: &crate::project::ProjectApi,
        g: &GenGroup,
        known: &mut dyn Known,
        out: &mut dyn Write,
    ) -> Result<State, Failure> {
        let io = |e: std::io::Error| runtime(e);
        let Some(((root_t, root_n), also)) = g.members.split_first() else { return Ok(State::Done) };
        let what = |t: &Target, n: &str| format!("{} variable {n}", t.label());
        // Asked by an earlier deploy and not decided yet: never asked twice.
        if g.kind == Gen::ApiKey
            && let Some(id) = known.pending_app_key(root_t, root_n, &g.scopes)
        {
            writeln!(out, "{}: still waits for approval {}", what(root_t, root_n), term::line(&id)).map_err(io)?;
            return Ok(State::Approval(id, None));
        }
        let req = GenRequest {
            target: root_t,
            key: root_n,
            kind: g.kind,
            overwrite: false,
            scopes: &g.scopes,
            public_key: None,
            also,
        };
        let answer = match vars::generate_on_engine(api, &req) {
            Ok(a) => a,
            // Set meanwhile by someone else: kept, never replaced.
            Err(e) if e.status == 409 && e.kind == "variable_already_exists" => {
                writeln!(out, "{}: kept: it was set meanwhile", what(root_t, root_n)).map_err(io)?;
                return Ok(State::Done);
            }
            Err(e) => return Err(hosting::engine(&what(root_t, root_n), &e)),
        };
        match answer {
            GenAnswer::Created(made) => {
                let fp = made.fingerprint.map(|f| format!(", fingerprint {f}")).unwrap_or_default();
                for (t, n) in &g.members {
                    writeln!(out, "{}: set (generated by Zarpa{fp})", what(t, n)).map_err(io)?;
                }
                Ok(State::Done)
            }
            GenAnswer::Approval { id, url } => {
                for (t, n) in &g.members {
                    writeln!(out, "{}: waits for approval {}", what(t, n), term::line(&id)).map_err(io)?;
                }
                Ok(State::Approval(id, url))
            }
            GenAnswer::Unsupported if self.has_fallback(g) => {
                // An older engine: the CLI's own value, one for the group.
                for s in self.to_set.iter().filter(|s| g.members.iter().any(|(t, n)| *t == s.target && *n == s.name)) {
                    write_one(api, s, known, out)?;
                }
                Ok(State::Done)
            }
            GenAnswer::Unsupported => Err(Failure(
                exit::RUNTIME,
                format!(
                    "this Zarpa server is too old to generate {} ({} on {}); update it or set the value with \
                     zarpa env set {} {}",
                    g.kind,
                    root_n,
                    root_t.label(),
                    root_n,
                    root_t.flag()
                ),
            )),
        }
    }

    /// Notes for the groups this deploy could not generate, and for the
    /// required variables that wait for an approval.
    pub(crate) fn finish(&self, out: &mut dyn Write) -> Result<(), Failure> {
        let io = |e: std::io::Error| runtime(e);
        let names = |list: &[(Target, String)]| {
            list.iter().map(|(t, n)| format!("{n} ({})", t.label())).collect::<Vec<_>>().join(", ")
        };
        for (g, state) in &self.groups {
            let line = match state {
                State::Done => continue,
                State::Waiting => format!(
                    "note: {} not generated yet: a site or function of the group was not created in this run \
                     (it may wait for approval); run zarpa deploy again once it exists",
                    names(&g.members)
                ),
                State::Approval(..) if g.required.is_empty() => continue,
                State::Approval(id, url) => format!(
                    "note: required variable(s) {} are missing until approval {id} is granted in the console{}; \
                     the engine creates the value then, with no new deploy{}. An owner or admin of the \
                     organization grants it; signing out of this login before that (zarpa logout) cancels it",
                    names(&g.required),
                    url.as_ref().map(|u| format!(" ({u})")).unwrap_or_default(),
                    if g.kind == Gen::ApiKey { ". Until then the app cannot use its data" } else { "" }
                ),
            };
            writeln!(out, "{}", term::line(&line)).map_err(io)?;
        }
        Ok(())
    }
}

/// Writes the resolved variables of `target`, which exists now (it was
/// just created or updated), after generating the groups it completes.
pub(crate) fn write_vars(
    api: &crate::project::ProjectApi,
    w: &mut VarWrites,
    target: &Target,
    known: &mut dyn Known,
    out: &mut dyn Write,
) -> Result<(), Failure> {
    w.mark_ready(target.clone());
    w.generate_ready(api, known, out)?;
    for v in w.to_set.iter().filter(|v| &v.target == target && !w.generated(&v.target, &v.name)) {
        write_one(api, v, known, out)?;
    }
    Ok(())
}

/// Writes one variable; its name and state only are printed.
fn write_one(
    api: &crate::project::ProjectApi,
    v: &ToSet,
    known: &mut dyn Known,
    out: &mut dyn Write,
) -> Result<(), Failure> {
    let what = format!("{} variable {}", v.target.label(), v.name);
    let line = match vars::write(api, v, Some(known)).map_err(|e| hosting::engine(&what, &e))? {
        Written::Set => format!("{what}: set"),
        Written::Unchanged => return Ok(()),
        Written::NoSiteYet => format!("{what}: not set yet: the site does not exist; zarpa deploy --site sets it"),
        Written::KeptOwn => format!("{what}: kept: it holds another address, set by hand"),
        Written::Approval(id) => format!("{what}: waits for approval {}", term::line(&id)),
    };
    writeln!(out, "{line}").map_err(runtime)
}
