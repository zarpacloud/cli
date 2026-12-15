//! The site's chosen label on the engine's site domain
//! (`<label>.onzarpa.com`). This is only the shape check the CLI runs
//! before it sends a label or refuses one in `zarpa.json`; the engine stays
//! the authority (reserved words, brands, taken and held labels).

/// Shortest label the engine accepts.
pub const MIN_LEN: usize = 3;
/// Longest label the engine accepts.
pub const MAX_LEN: usize = 40;

/// The label in the form the engine stores it (lowercase), or why it is
/// refused. The input is not trimmed: a space is refused like any other
/// character outside `a-z`, `0-9` and hyphen.
pub fn normalize_label(raw: &str) -> Result<String, String> {
    if !raw.is_ascii() {
        return Err("a subdomain is ASCII only: a-z, 0-9 and hyphens".into());
    }
    let label = raw.to_ascii_lowercase();
    let n = label.len();
    if !(MIN_LEN..=MAX_LEN).contains(&n) {
        return Err(format!("a subdomain has {MIN_LEN} to {MAX_LEN} characters (got {n})"));
    }
    if !label.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') {
        return Err("a subdomain uses only a-z, 0-9 and hyphens".into());
    }
    if label.starts_with('-') || label.ends_with('-') {
        return Err("a subdomain cannot start or end with a hyphen".into());
    }
    if label.as_bytes().get(2..4) == Some(b"--") {
        return Err("a subdomain cannot have -- at its third and fourth characters".into());
    }
    if is_default_host_shape(&label) {
        return Err(
            "a subdomain cannot look like a default address (a final hyphen and six a-z or 2-7 characters)".into()
        );
    }
    Ok(label)
}

/// Whether `label` has the shape of a site's default host label: a final
/// hyphen and exactly six characters of `a-z` or `2-7` (`shop-k3j7xq`).
pub fn is_default_host_shape(label: &str) -> bool {
    let b = label.as_bytes();
    b.len() >= 7
        && b[b.len() - 7] == b'-'
        && b[b.len() - 6..].iter().all(|c| c.is_ascii_lowercase() || (b'2'..=b'7').contains(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_and_folds_a_good_label() {
        assert_eq!(normalize_label("Mi-Tienda2").as_deref(), Ok("mi-tienda2"));
        assert!(normalize_label("abc").is_ok());
        assert!(normalize_label(&"a".repeat(40)).is_ok());
    }

    #[test]
    fn refuses_bad_shapes() {
        assert!(normalize_label("ab").is_err());
        assert!(normalize_label(&"a".repeat(41)).is_err());
        assert!(normalize_label("-abc").is_err());
        assert!(normalize_label("abc-").is_err());
        assert!(normalize_label("ab--c").is_err());
        assert!(normalize_label("a_b").is_err());
        assert!(normalize_label("a b").is_err());
        assert!(normalize_label("tiendá").is_err());
    }

    #[test]
    fn refuses_the_default_host_shape() {
        assert!(normalize_label("shop-k3j7xq").is_err());
        assert!(is_default_host_shape("shop-k3j7xq"));
        // Seven characters after the hyphen, or a missing hyphen, is a normal label.
        assert!(!is_default_host_shape("shop-k3j7xqa"));
        assert!(!is_default_host_shape("shopk3j7xq"));
        assert!(normalize_label("shop-k3j7xqa").is_ok());
        // Digits 0, 1, 8 and 9 are outside the default alphabet.
        assert!(!is_default_host_shape("shop-k3j9x1"));
    }
}
