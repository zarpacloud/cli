//! Listen on the port Zarpa gives (`PORT`), keeping the literal as the
//! local fallback: `.listen(3000` → `.listen(process.env.PORT ?? 3000`,
//! `.listen({ port: 3000` → `.listen({ port: Number(process.env.PORT ?? 3000)`.
use super::Edit;
use regex::Regex;
use std::sync::LazyLock;

static PLAIN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\.listen\(\s*(\d{2,5})\b").expect("regex"));
static OBJECT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\.listen\(\s*\{\s*port\s*:\s*(\d{2,5})\b").expect("regex"));

pub fn env_port(src: Option<&str>, file: &str) -> Edit {
    let Some(src) = src else { return Edit::Noop };
    if src.contains("process.env.PORT") {
        return Edit::Noop;
    }
    let out = OBJECT.replace(src, ".listen({ port: Number(process.env.PORT ?? $1)");
    let out =
        if out != src { out.into_owned() } else { PLAIN.replace(src, ".listen(process.env.PORT ?? $1").into_owned() };
    if out == src {
        return Edit::Manual(format!("In {file}, make the server listen on process.env.PORT"));
    }
    Edit::Content(out)
}
