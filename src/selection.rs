//! Pure helpers to resolve user-supplied adapter and connection names.

use crate::error::{Error, Result, quote};

/// Normalize `{GUID}`, `prefix_GUID` and bare GUIDs to the lowercase hyphenated form.
///
/// Returns `None` when `value` does not contain a GUID.
pub fn normalize_guid(value: &str) -> Option<String> {
    let trimmed = value.trim().trim_matches(['{', '}']);
    let tail = trimmed.rsplit('_').next().unwrap_or(trimmed);
    let hex: String = tail
        .replace("urn:", "")
        .replace("uuid:", "")
        .trim_matches(['{', '}'])
        .chars()
        .filter(|&c| c != '-')
        .collect();
    if hex.len() != 32 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let hex = hex.to_ascii_lowercase();
    Some(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

/// Comparison key: canonical GUID when `value` is one, lowercased text otherwise.
pub fn fold(value: &str) -> String {
    normalize_guid(value).unwrap_or_else(|| value.trim().to_lowercase())
}

/// Something the user can pick by name, description or id.
pub trait Candidate {
    /// Every string the user may type to select this item; empty strings never match.
    fn keys(&self) -> Vec<&str>;
    /// How the item is listed in error messages.
    fn label(&self) -> String;
}

/// Return the single item for which any key matches `query`.
///
/// Fails listing the candidates when nothing or more than one item matches, so
/// the user can fix the name without running `list`.
pub fn find_one<'a, T: Candidate>(items: &'a [T], query: &str, kind: &str) -> Result<&'a T> {
    let wanted = fold(query);
    let matches: Vec<&T> = items
        .iter()
        .filter(|item| {
            item.keys()
                .into_iter()
                .any(|key| !key.is_empty() && fold(key) == wanted)
        })
        .collect();

    match matches.as_slice() {
        [one] => Ok(one),
        [] => {
            let available = join_labels(items.iter());
            let available = if available.is_empty() {
                "none".to_owned()
            } else {
                available
            };
            Err(Error::Hotspot(format!(
                "{kind} {} not found. Available: {available}",
                quote(query)
            )))
        }
        many => Err(Error::Hotspot(format!(
            "{kind} {} is ambiguous: {}",
            quote(query),
            join_labels(many.iter().copied())
        ))),
    }
}

fn join_labels<'a, T: Candidate + 'a>(items: impl Iterator<Item = &'a T>) -> String {
    items.map(Candidate::label).collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    const GUID: &str = "c2e54dec-e50e-4ff9-8559-ed50176f8474";

    #[test]
    fn normalize_guid_accepts_windows_spellings() {
        let upper = GUID.to_uppercase();
        for value in [
            GUID.to_owned(),
            upper.clone(),
            format!("{{{upper}}}"),
            format!("\\DEVICE\\TCPIP_{{{GUID}}}"),
            format!("  {GUID} "),
            GUID.replace('-', ""),
        ] {
            assert_eq!(normalize_guid(&value).as_deref(), Some(GUID), "{value}");
        }
    }

    #[test]
    fn normalize_guid_rejects_names() {
        for value in [
            "Wi-Fi 2",
            "",
            "{}",
            "c2e54dec-e50e-4ff9-8559-ed50176f847",
            "g2e54dec-e50e-4ff9-8559-ed50176f8474",
        ] {
            assert_eq!(normalize_guid(value), None, "{value}");
        }
    }

    #[test]
    fn fold_is_case_insensitive_for_names() {
        assert_eq!(fold(" Wi-Fi "), fold("wi-fi"));
    }

    struct Item(&'static str, &'static str, &'static str);

    impl Candidate for Item {
        fn keys(&self) -> Vec<&str> {
            vec![self.0, self.1, self.2]
        }
        fn label(&self) -> String {
            self.0.to_owned()
        }
    }

    const ITEMS: [Item; 2] = [
        Item("Wi-Fi", "Intel AX201", GUID),
        Item("Wi-Fi 2", "Realtek", "0f32332e-bbf1-4224-a3a7-c3157f45de75"),
    ];

    fn message(result: Result<&Item>) -> String {
        result.err().expect("expected an error").to_string()
    }

    #[test]
    fn find_one_matches_any_key() {
        let braced = format!("{{{}}}", GUID.to_uppercase());
        for query in ["wi-fi", "INTEL ax201", braced.as_str()] {
            let found = find_one(&ITEMS, query, "Adapter").unwrap();
            assert!(std::ptr::eq(found, &ITEMS[0]), "{query}");
        }
    }

    #[test]
    fn find_one_lists_candidates_when_missing() {
        assert_eq!(
            message(find_one(&ITEMS, "eth9", "Adapter")),
            "Adapter 'eth9' not found. Available: Wi-Fi, Wi-Fi 2"
        );
        assert_eq!(
            message(find_one::<Item>(&[], "eth9", "Adapter")),
            "Adapter 'eth9' not found. Available: none"
        );
    }

    #[test]
    fn find_one_reports_ambiguity() {
        let items = [Item("a", "same", ""), Item("b", "same", "")];
        assert_eq!(
            message(find_one(&items, "same", "Source")),
            "Source 'same' is ambiguous: a, b"
        );
    }

    #[test]
    fn find_one_ignores_empty_keys() {
        let items = [Item("a", "", ""), Item("b", "", "")];
        assert!(message(find_one(&items, "", "X")).contains("not found"));
    }
}
