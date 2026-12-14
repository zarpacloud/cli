//! Which variables share one value: every declared variable with its
//! target, and the `sameAs` groups (root first).
use super::Target;
use crate::manifest::{Manifest, VarRef, Variable};
use std::collections::BTreeMap;

/// Every declared variable with its target.
pub fn declared(m: &Manifest) -> Vec<(Target, &Variable)> {
    let mut out = Vec::new();
    if let Some(s) = &m.site {
        out.extend(s.variables.iter().map(|v| (Target::Site(s.id.clone()), v)));
    }
    for f in &m.functions {
        out.extend(f.variables.iter().map(|v| (Target::Function(f.id.clone()), v)));
    }
    out
}

/// The `(target, name)` a variable takes its value from (itself, or its
/// `sameAs`).
pub fn root_of(m: &Manifest, t: &Target, v: &Variable) -> (Target, String) {
    match v.same_as.as_deref().and_then(VarRef::parse) {
        Some(VarRef::Site(name)) => (Target::Site(m.site.as_ref().map(|s| s.id.clone()).unwrap_or_default()), name),
        Some(VarRef::Function { id, name }) => (Target::Function(id), name),
        None => (t.clone(), v.name.clone()),
    }
}

/// The groups of variables sharing one value, in declaration order: the
/// root first.
pub fn groups(m: &Manifest) -> Vec<Vec<(Target, &Variable)>> {
    let all = declared(m);
    let mut order: Vec<(Target, String)> = Vec::new();
    let mut by_root: BTreeMap<(Target, String), Vec<(Target, &Variable)>> = BTreeMap::new();
    for (t, v) in &all {
        let root = root_of(m, t, v);
        if !order.contains(&root) {
            order.push(root.clone());
        }
        let members = by_root.entry(root.clone()).or_default();
        if root == (t.clone(), v.name.clone()) {
            members.insert(0, (t.clone(), *v));
        } else {
            members.push((t.clone(), *v));
        }
    }
    order.into_iter().filter_map(|r| by_root.remove(&r)).collect()
}
