//! `from: "serverKey"`: the app's own server key. The engine makes one per
//! variable (kind `apikey`, the scopes of `serverKey.scopes`) and only the
//! variable holds it: it never expires, it does not depend on the login
//! that deployed the app, and it dies with its variable, site or function.
//! A person approves it the first time.
//!
//! An engine without the generate route still gets the older key, minted
//! through the login (it lasts 90 days and dies with `zarpa logout`): the
//! deferred value kept in `to_set` is that fallback.
use super::{EngineVar, GenGroup, Member, Resolution, Target, ToSet, VarValue};
use crate::manifest::{Builtin, Gen, Manifest};

/// Plans the key of every member of a `from: "serverKey"` group: each one
/// gets its own, so stopping one never stops another. A value that exists
/// is never replaced.
pub(super) fn plan<'a>(
    m: &Manifest,
    members: &[Member],
    find: &dyn Fn(&Target, &str) -> Option<&'a EngineVar>,
    r: &mut Resolution,
) {
    for (t, v) in members {
        if let Some(held) = find(t, &v.name) {
            if !held.generated {
                r.notes.push(unmanaged_note(t, &v.name));
            }
            continue;
        }
        r.to_set.push(ToSet {
            target: t.clone(),
            name: v.name.clone(),
            value: VarValue::Deferred(Builtin::ServerKey),
            secret: true,
            existing_id: None,
            current: None,
        });
        // Without `serverKey.scopes` the deferred value reports the mistake.
        let Some(key) = &m.server_key else { continue };
        let member = (t.clone(), v.name.clone());
        r.generate.push(GenGroup {
            kind: Gen::ApiKey,
            scopes: key.scopes.clone(),
            required: if v.is_required() { vec![member.clone()] } else { Vec::new() },
            members: vec![member],
        });
    }
}

fn unmanaged_note(t: &Target, name: &str) -> String {
    format!(
        "{name} ({}) does not hold a key Zarpa manages. A key made by an older zarpa deploy stops working after 90 \
         days, and as soon as you run zarpa logout: replace it with the app's own key, which does not expire, with \
         zarpa env generate {name} {} --overwrite. A key you made in the console and set yourself needs no change",
        t.label(),
        t.flag()
    )
}
