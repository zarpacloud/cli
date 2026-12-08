//! Backend SDKs in `package.json`: Appwrite (Zarpa speaks its API),
//! Supabase and Firebase (a migration needs a plan), and Zarpa's own.
use super::{Ctx, SdkUse};

/// Package → family.
const SDKS: [(&str, &str); 10] = [
    ("appwrite", "appwrite"),
    ("node-appwrite", "appwrite"),
    ("react-native-appwrite", "appwrite"),
    ("@supabase/supabase-js", "supabase"),
    ("@supabase/ssr", "supabase"),
    ("firebase", "firebase"),
    ("firebase-admin", "firebase"),
    ("@zarpa/sdk", "zarpa"),
    ("@angular/fire", "firebase"),
    ("reactfire", "firebase"),
];

pub fn detect(ctx: &Ctx) -> Vec<SdkUse> {
    let Some(p) = ctx.pkg.as_ref() else { return Vec::new() };
    SDKS.iter()
        .filter_map(|(pkg, family)| {
            p.deps.get(*pkg).map(|v| SdkUse {
                family: family.to_string(),
                package: pkg.to_string(),
                version: v.clone(),
            })
        })
        .collect()
}
