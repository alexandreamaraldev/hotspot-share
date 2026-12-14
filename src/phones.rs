//! What the project knows about phones, whatever the operating system.

pub const MAX_NAME: usize = 64;

/// Unicode format characters (category Cf): invisible, and some (bidi overrides)
/// reorder the text around them, so they never reach the terminal.
fn is_format(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{0600}'..='\u{0605}'
            | '\u{061C}'
            | '\u{06DD}'
            | '\u{070F}'
            | '\u{0890}'..='\u{0891}'
            | '\u{08E2}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206F}'
            | '\u{FEFF}'
            | '\u{FFF9}'..='\u{FFFB}'
            | '\u{110BD}'
            | '\u{110CD}'
            | '\u{13430}'..='\u{1343F}'
            | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0001}'
            | '\u{E0020}'..='\u{E007F}'
    )
}

fn is_private_use(c: char) -> bool {
    matches!(c, '\u{E000}'..='\u{F8FF}' | '\u{F0000}'..='\u{FFFFD}' | '\u{100000}'..='\u{10FFFD}')
}

/// Like Python's `str.isprintable`: no control, format, private-use or separator
/// characters other than the ASCII space.
fn is_printable(c: char) -> bool {
    c == ' ' || !(c.is_control() || c.is_whitespace() || is_format(c) || is_private_use(c))
}

/// A printable one-line name.
///
/// Names come from the phone (or its USB descriptors) and end up in the
/// terminal, so control characters such as escape sequences are dropped.
pub fn clean_name(name: &str) -> Option<String> {
    let printable: String = name.chars().filter(|&c| is_printable(c)).collect();
    let name: String = printable.trim().chars().take(MAX_NAME).collect();
    (!name.is_empty()).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_name_drops_control_characters() {
        assert_eq!(
            clean_name("\x1b[31mAlice\x07's\niPhone").as_deref(),
            Some("[31mAlice'siPhone")
        );
    }

    #[test]
    fn clean_name_drops_invisible_and_reordering_characters() {
        assert_eq!(
            clean_name("Al\u{202E}ice\u{200B}\u{00A0}Phone").as_deref(),
            Some("AlicePhone")
        );
        assert_eq!(
            clean_name("Bob's iPhone 📱").as_deref(),
            Some("Bob's iPhone 📱")
        );
    }

    #[test]
    fn clean_name_caps_the_length_and_rejects_blanks() {
        assert_eq!(
            clean_name(&"a".repeat(500)).unwrap().chars().count(),
            MAX_NAME
        );
        assert_eq!(
            clean_name(&"é".repeat(500)).unwrap().chars().count(),
            MAX_NAME
        );
        assert_eq!(clean_name("   "), None);
        assert_eq!(clean_name(""), None);
    }
}
