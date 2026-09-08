use unicode_normalization::UnicodeNormalization;

/// Escapes ANSI escape sequences, OSC strings, directional overrides (bidi controls),
/// and flags or sanitizes confusable characters according to Spec §18 and Plan U1.
pub fn sanitize_presentation_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        match ch {
            // ANSI escape sequence start (ESC [ or ESC ])
            '\x1B' => {
                out.push_str("[ESC]");
                if let Some(&next_ch) = chars.peek()
                    && (next_ch == '[' || next_ch == ']')
                {
                    // Skip sequence until terminating character
                    chars.next();
                    for seq_ch in chars.by_ref() {
                        // Terminating range for ANSI or OSC (BEL or ST)
                        if ('@'..='~').contains(&seq_ch) || seq_ch == '\x07' {
                            break;
                        }
                    }
                }
            }
            // Bidirectional control characters
            '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}' => {
                out.push_str(&format!("[U+{:04X}]", ch as u32));
            }
            // Zero-width characters
            '\u{200B}'..='\u{200D}' | '\u{FEFF}' => {
                out.push_str(&format!("[ZW:U+{:04X}]", ch as u32));
            }
            // Control characters (except tab, newline, carriage return)
            c if c.is_control() && c != '\t' && c != '\n' && c != '\r' => {
                out.push_str(&format!("[CTRL:U+{:04X}]", c as u32));
            }
            c => {
                out.push(c);
            }
        }
    }

    out.nfc().collect()
}

/// Checks if a character belongs to a common script that has homoglyphs with Latin characters
/// (e.g. Cyrillic or Greek lookalikes like 'а' U+0430 for 'a', 'е' U+0435 for 'e').
fn is_confusable_homoglyph_with_latin(c: char) -> Option<&'static str> {
    match c {
        // Cyrillic small letters matching Latin
        'а' => Some("cyrillic:a"),
        'с' => Some("cyrillic:c"),
        'е' => Some("cyrillic:e"),
        'о' => Some("cyrillic:o"),
        'р' => Some("cyrillic:p"),
        'ѕ' => Some("cyrillic:s"),
        'і' => Some("cyrillic:i"),
        'ј' => Some("cyrillic:j"),
        'у' => Some("cyrillic:y"),
        'х' => Some("cyrillic:x"),
        // Cyrillic capital letters matching Latin
        'А' => Some("cyrillic:A"),
        'В' => Some("cyrillic:B"),
        'С' => Some("cyrillic:C"),
        'Е' => Some("cyrillic:E"),
        'Н' => Some("cyrillic:H"),
        'І' => Some("cyrillic:I"),
        'Ј' => Some("cyrillic:J"),
        'К' => Some("cyrillic:K"),
        'М' => Some("cyrillic:M"),
        'О' => Some("cyrillic:O"),
        'Р' => Some("cyrillic:P"),
        'Ѕ' => Some("cyrillic:S"),
        'Т' => Some("cyrillic:T"),
        'Х' => Some("cyrillic:X"),
        // Greek small/capital letters matching Latin
        'ο' => Some("greek:o"),
        'ν' => Some("greek:v"),
        'Α' => Some("greek:A"),
        'Β' => Some("greek:B"),
        'Ε' => Some("greek:E"),
        'Ζ' => Some("greek:Z"),
        'Η' => Some("greek:H"),
        'Ι' => Some("greek:I"),
        'Κ' => Some("greek:K"),
        'Μ' => Some("greek:M"),
        'Ν' => Some("greek:N"),
        'Ο' => Some("greek:O"),
        'Ρ' => Some("greek:P"),
        'Τ' => Some("greek:T"),
        'Υ' => Some("greek:Y"),
        'Χ' => Some("greek:X"),
        _ => None,
    }
}

/// Sanitizes a path for terminal presentation, rendering invisible/bidi characters visible
/// and flagging mixed-script or confusable homoglyphs according to Spec §18 and Plan U1.
pub fn sanitize_presentation_path(path: &str) -> String {
    let sanitized_text = sanitize_presentation_text(path);
    let mut out = String::with_capacity(sanitized_text.len());

    let mut has_ascii_latin = false;
    let mut has_confusables = false;

    for c in sanitized_text.chars() {
        if c.is_ascii_alphabetic() {
            has_ascii_latin = true;
        }
        if is_confusable_homoglyph_with_latin(c).is_some() {
            has_confusables = true;
        }
    }

    for c in sanitized_text.chars() {
        if let Some(target) = is_confusable_homoglyph_with_latin(c) {
            // If mixed with ASCII or presenting a homoglyph, flag it visibly
            if has_ascii_latin || has_confusables {
                out.push_str(&format!("[CONFUSABLE:{target}:U+{:04X}]", c as u32));
                continue;
            }
        }
        if c == '"' {
            out.push_str("\\\"");
        } else {
            out.push(c);
        }
    }

    out
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_ansi_sequences() {
        let raw = "\x1B[31mRed Text\x1B[0m";
        let clean = sanitize_presentation_text(raw);
        assert!(!clean.contains("\x1B"));
        assert!(clean.contains("[ESC]"));
        assert!(clean.contains("Red Text"));
    }

    #[test]
    fn neutralizes_bidi_controls() {
        // Right-to-Left Override (U+202E)
        let raw = "filename\u{202E}txt.exe";
        let clean = sanitize_presentation_text(raw);
        assert!(!clean.contains('\u{202E}'));
        assert!(clean.contains("[U+202E]"));
    }

    #[test]
    fn neutralizes_zero_width_chars() {
        let raw = "foo\u{200B}bar";
        let clean = sanitize_presentation_text(raw);
        assert!(!clean.contains('\u{200B}'));
        assert!(clean.contains("[ZW:U+200B]"));
    }

    #[test]
    fn flags_cyrillic_homoglyphs_in_latin_paths() {
        // Latin 'p', 'a', 't', 'h', but with Cyrillic 'а' (U+0430)
        let spoofed = "p\u{0430}th/file.txt";
        let clean = sanitize_presentation_path(spoofed);
        assert!(clean.contains("[CONFUSABLE:cyrillic:a:U+0430]"));
        assert!(clean.contains("file.txt"));
    }

    #[test]
    fn preserves_normal_clean_paths() {
        let clean_path = "src/main.rs";
        let sanitized = sanitize_presentation_path(clean_path);
        assert_eq!(sanitized, "src/main.rs");
    }
}
