//! One Appwrite user on Zarpa: the hash import route and body, then what
//! those routes do not take.
use crate::console::seg;
use crate::http::ApiError;
use crate::project::{Method, ProjectApi};
use crate::term;
use serde_json::{Value, json};

fn id(u: &Value) -> String {
    u["$id"].as_str().unwrap_or_default().to_string()
}

/// The engine route and body that import one Appwrite user with its hash.
/// `Err(reason)` for a hash Zarpa does not take.
pub fn user_import(u: &Value) -> Result<(String, Value), String> {
    let uid = id(u);
    let text = |k: &str| u.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
    let mut body = json!({"userId": uid});
    for k in ["email", "phone", "name"] {
        if let Some(v) = text(k) {
            body[k] = json!(v);
        }
    }
    let Some(hash) = text("password") else {
        // OAuth, phone or anonymous users have no password.
        return Ok(("/users".into(), body));
    };
    body["password"] = json!(hash);
    let opt = u.get("hashOptions").cloned().unwrap_or(Value::Null);
    let o = |k: &str| opt.get(k).cloned().unwrap_or(Value::Null);
    let algo = text("hash").or_else(|| opt.get("type").and_then(Value::as_str).map(str::to_string)).unwrap_or_default();
    let route = match algo.as_str() {
        "argon2" => "argon2",
        "bcrypt" => "bcrypt",
        "md5" => "md5",
        "phpass" => "phpass",
        "sha" => {
            if let Some(v) = opt.get("version").and_then(Value::as_str) {
                body["passwordVersion"] = json!(v);
            }
            "sha"
        }
        "scrypt" => {
            body["passwordSalt"] = o("salt");
            body["passwordCpu"] = o("costCpu");
            body["passwordMemory"] = o("costMemory");
            body["passwordParallel"] = o("costParallel");
            body["passwordLength"] = o("length");
            "scrypt"
        }
        "scryptMod" | "scrypt-modified" => {
            body["passwordSalt"] = o("salt");
            body["passwordSaltSeparator"] = o("saltSeparator");
            body["passwordSignerKey"] = o("signerKey");
            "scrypt-modified"
        }
        other => return Err(format!("password hash {} is not one Zarpa imports", term::line(other))),
    };
    Ok((format!("/users/{route}"), body))
}

/// What the create routes do not take: labels, blocked status, verification
/// and preferences, and the phone's. Returns each part Zarpa did not keep.
pub(super) fn user_extras(dst: &ProjectApi, u: &Value) -> Vec<(&'static str, ApiError)> {
    let path = match seg(&id(u)) {
        Ok(uid) => format!("/users/{uid}"),
        Err(e) => return vec![("details", e)],
    };
    let mut lost = Vec::new();
    let mut set = |part: &'static str, method: Method, route: &str, body: Value| {
        if let Err(e) = write(dst, method, &format!("{path}/{route}"), &body) {
            lost.push((part, e));
        }
    };
    if let Some(labels) = u.get("labels").and_then(Value::as_array).filter(|l| !l.is_empty()) {
        set("labels", Method::PUT, "labels", json!({"labels": labels}));
    }
    if u.get("status") == Some(&Value::Bool(false)) {
        set("blocked status", Method::PATCH, "status", json!({"status": false}));
    }
    if u.get("emailVerification") == Some(&Value::Bool(true)) {
        set("email verification", Method::PATCH, "verification", json!({"emailVerification": true}));
    }
    if let Some(prefs) = u.get("prefs").and_then(Value::as_object).filter(|p| !p.is_empty()) {
        set("preferences", Method::PATCH, "prefs", json!({"prefs": prefs}));
    }
    if let Some(phone) = u.get("phone").and_then(Value::as_str).filter(|p| !p.is_empty())
        && let Err(e) = phone_kept(dst, &path, phone, u.get("phoneVerification") == Some(&Value::Bool(true)))
    {
        lost.push(("phone", e));
    }
    lost
}

/// Checks that the created user holds `phone`, then marks it verified when it
/// was. An engine whose hash import routes ignore `phone` leaves it empty, and
/// a verified empty phone must not be written. The session key cannot read
/// users, so the (no-op) write of "not verified" is what tells.
fn phone_kept(dst: &ProjectApi, path: &str, phone: &str, verified: bool) -> Result<(), ApiError> {
    let route = format!("{path}/verification/phone");
    let user = write(dst, Method::PATCH, &route, &json!({"phoneVerification": false}))?;
    if user["phone"].as_str() != Some(phone) {
        return Err(ApiError::local(
            "phone_not_kept",
            "this Zarpa server does not import the phone of a password user",
        ));
    }
    if verified {
        write(dst, Method::PATCH, &route, &json!({"phoneVerification": true}))?;
    }
    Ok(())
}

/// One write. `202 approval_required` (a change that waits for a person) has
/// not happened: it is an error here, never a success.
fn write(dst: &ProjectApi, method: Method, path: &str, body: &Value) -> Result<Value, ApiError> {
    let answer = dst.call(method, path, body)?;
    if answer["type"] == "approval_required" {
        return Err(ApiError::local("approval_required", "the change waits for a person's approval"));
    }
    Ok(answer)
}
