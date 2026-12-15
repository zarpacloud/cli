//! What a variable's `generate` asks for: the kind of value Zarpa creates
//! once and never prints (`hex:32`, `uuid`, `ed25519`, `apikey`, ...), and
//! the checks `zarpa validate` runs on it (`scopes` with `apikey`, no
//! sharing of keypairs or API keys).
//!
//! The legacy spellings `hex32` and `base64url32` stay valid forever and
//! are written back exactly as they were read.
use super::{Issue, Manifest, VarRef, Variable, key_scopes};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

/// Random bytes a `hex:N` or `base64url:N` value holds.
pub const GEN_BYTES: std::ops::RangeInclusive<u16> = 16..=64;
/// Characters of a `password:N` value.
pub const GEN_PASSWORD_CHARS: std::ops::RangeInclusive<u16> = 16..=128;
/// RSA key sizes.
pub const GEN_RSA_BITS: [u16; 3] = [2048, 3072, 4096];

/// A value Zarpa generates and never prints. The engine makes it (`POST
/// …/variables/generate`); the CLI makes the legacy kinds itself only
/// for an engine without that route.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Gen {
    /// `hex32`: 32 random bytes, hex (legacy spelling of `hex:32`).
    Hex32,
    /// `base64url32`: 32 random bytes, base64url without padding (legacy
    /// spelling of `base64url:32`).
    Base64url32,
    /// `hex:N`: N random bytes, lowercase hex.
    Hex(u16),
    /// `base64url:N`: N random bytes, base64url without padding.
    Base64url(u16),
    /// `uuid`: a UUID v4.
    Uuid,
    /// `password:N`: N characters of letters, digits and `-_.~`.
    Password(u16),
    /// `ed25519`: a keypair; the public half goes to `NAME_PUBLIC`.
    Ed25519,
    /// `rsa:BITS`: a keypair; the public half goes to `NAME_PUBLIC`.
    Rsa(u16),
    /// `apikey`: a Zarpa project API key held only by the variable.
    ApiKey,
}

impl Gen {
    /// Parses a kind as zarpa.json and the engine write it.
    pub fn parse(s: &str) -> Option<Gen> {
        let num = |n: &str| n.parse::<u16>().ok().filter(|_| !n.starts_with('0') && !n.starts_with('+'));
        let in_range = |n: &str, r: &std::ops::RangeInclusive<u16>| num(n).filter(|v| r.contains(v));
        Some(match s {
            "hex32" => Gen::Hex32,
            "base64url32" => Gen::Base64url32,
            "uuid" => Gen::Uuid,
            "ed25519" => Gen::Ed25519,
            "apikey" => Gen::ApiKey,
            _ => {
                let (kind, n) = s.split_once(':')?;
                match kind {
                    "hex" => Gen::Hex(in_range(n, &GEN_BYTES)?),
                    "base64url" => Gen::Base64url(in_range(n, &GEN_BYTES)?),
                    "password" => Gen::Password(in_range(n, &GEN_PASSWORD_CHARS)?),
                    "rsa" => Gen::Rsa(num(n).filter(|b| GEN_RSA_BITS.contains(b))?),
                    _ => return None,
                }
            }
        })
    }

    /// The kind as the engine's contract names it: legacy spellings become
    /// `hex:32` and `base64url:32` (the engine takes both forms).
    pub fn kind(self) -> String {
        match self {
            Gen::Hex32 => "hex:32".into(),
            Gen::Base64url32 => "base64url:32".into(),
            other => other.to_string(),
        }
    }

    /// `hex32` and `base64url32`: the CLI can make them itself when the
    /// engine has no generate route (an older server).
    pub fn is_legacy(self) -> bool {
        matches!(self, Gen::Hex32 | Gen::Base64url32)
    }

    /// A keypair: the public half is a second, non-secret variable.
    pub fn is_keypair(self) -> bool {
        matches!(self, Gen::Ed25519 | Gen::Rsa(_))
    }

    /// One value may be shared by several variables (`sameAs`): every kind
    /// but keypairs and API keys.
    pub fn shareable(self) -> bool {
        !self.is_keypair() && self != Gen::ApiKey
    }
}

/// Every kind, as `zarpa validate` and `zarpa env generate` list them.
pub const GEN_KINDS: &str =
    "hex:N, base64url:N (N 16-64), uuid, password:N (N 16-128), ed25519, rsa:2048|3072|4096, apikey";

impl fmt::Display for Gen {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Gen::Hex32 => f.write_str("hex32"),
            Gen::Base64url32 => f.write_str("base64url32"),
            Gen::Hex(n) => write!(f, "hex:{n}"),
            Gen::Base64url(n) => write!(f, "base64url:{n}"),
            Gen::Uuid => f.write_str("uuid"),
            Gen::Password(n) => write!(f, "password:{n}"),
            Gen::Ed25519 => f.write_str("ed25519"),
            Gen::Rsa(b) => write!(f, "rsa:{b}"),
            Gen::ApiKey => f.write_str("apikey"),
        }
    }
}

impl std::str::FromStr for Gen {
    type Err = String;

    fn from_str(s: &str) -> Result<Gen, String> {
        Gen::parse(s).ok_or_else(|| format!("unknown generate kind \"{s}\"; use one of {GEN_KINDS}"))
    }
}

impl Serialize for Gen {
    fn serialize<S: Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
        ser.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Gen {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Gen, D::Error> {
        let s = String::deserialize(de)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

/// `generate` and `scopes` of one variable: `scopes` only with `apikey`
/// and required there, every name a key scope; keypairs and API keys are
/// never shared through `sameAs`.
pub(super) fn check(m: &Manifest, v: &Variable, at: &str, out: &mut Vec<Issue>) {
    let name = v.name.as_str();
    match (v.generate, &v.scopes) {
        (Some(Gen::ApiKey), None) => out.push(Issue::new(
            at,
            format!("variable {name} generates an API key: list its \"scopes\" (for example [\"documents.read\"])"),
        )),
        (Some(Gen::ApiKey), Some(scopes)) => {
            for (si, s) in scopes.iter().enumerate() {
                if let Some(why) = key_scopes::refusal(s) {
                    out.push(Issue::new(format!("{at}/scopes/{si}"), why));
                }
            }
        }
        (_, Some(_)) => out.push(Issue::new(
            format!("{at}/scopes"),
            format!("variable {name} has \"scopes\", which only go with \"generate\": \"apikey\""),
        )),
        _ => {}
    }
    let shared = v.same_as.as_deref().and_then(VarRef::parse).and_then(|r| super::resolve_ref(m, &r));
    if let Some(g) = shared.and_then(|t| t.generate).filter(|g| !g.shareable()) {
        out.push(Issue::new(
            format!("{at}/sameAs"),
            format!(
                "variable {name} shares a generated {g}, which cannot be shared: give each variable its own \
                 \"generate\""
            ),
        ));
    }
}
