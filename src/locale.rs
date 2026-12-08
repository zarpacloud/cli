//! The CLI's language, from `LANG`: template names in es/en/pt/zh/ja,
//! doctor messages in es or en.
use crate::manifest::Localized;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Locale {
    Es,
    En,
    Pt,
    Zh,
    Ja,
}

impl Locale {
    /// `es*` → es, `pt*` → pt, `zh*` → zh, `ja*` → ja, anything else → en.
    pub fn from_lang(lang: Option<&str>) -> Locale {
        let l = lang.unwrap_or_default().to_ascii_lowercase();
        if l.starts_with("es") {
            Locale::Es
        } else if l.starts_with("pt") {
            Locale::Pt
        } else if l.starts_with("zh") {
            Locale::Zh
        } else if l.starts_with("ja") {
            Locale::Ja
        } else {
            Locale::En
        }
    }

    pub fn from_env() -> Locale {
        Locale::from_lang(std::env::var("LANG").ok().as_deref())
    }

    pub fn pick<'a>(&self, t: &'a Localized) -> &'a str {
        match self {
            Locale::Es => &t.es,
            Locale::En => &t.en,
            Locale::Pt => &t.pt,
            Locale::Zh => &t.zh,
            Locale::Ja => &t.ja,
        }
    }

    /// Doctor text exists in es and en only.
    pub fn spanish(&self) -> bool {
        *self == Locale::Es
    }
}
