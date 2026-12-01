/// Output formatting modes supported by the trusted CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum OutputFormat {
    Table,
    Text,
    Json,
    Jsonl,
    Diff,
}

/// Escapes untrusted presentation text:
/// Strips or escapes ANSI escape sequences (CSI, OSC 52 clipboard commands),
/// bidirectional control overrides (U+200E..U+200F, U+202A..U+202E), and zero-width characters (Spec §18, §21.2).
pub fn escape_terminal_string(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();

    while let Some(c) = chars.next() {
        match c {
            // ANSI / OSC: escape ESC and skip the rest of the sequence payload
            // (including OSC 52 clipboard commands) so it cannot execute in a terminal.
            '\x1b' => {
                out.push_str("\\x1b");
                match chars.peek() {
                    Some('[') => {
                        // CSI: consume until final byte 0x40–0x7E
                        out.push('[');
                        chars.next();
                        for ch in chars.by_ref() {
                            if ('\u{0040}'..='\u{007e}').contains(&ch) {
                                break;
                            }
                            out.push('?'); // neutralize payload
                        }
                    }
                    Some(']') => {
                        // OSC: consume until BEL or ST (ESC \)
                        out.push(']');
                        chars.next();
                        while let Some(ch) = chars.next() {
                            if ch == '\x07' {
                                break;
                            }
                            if ch == '\x1b' {
                                if chars.peek() == Some(&'\\') {
                                    chars.next();
                                }
                                break;
                            }
                            out.push('?');
                        }
                    }
                    _ => {}
                }
            }
            // Bidirectional override characters
            '\u{200e}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => {
                out.push_str(&format!("\\u{{{:04x}}}", c as u32));
            }
            // Zero-width
            '\u{200b}'..='\u{200d}' | '\u{feff}' => {
                out.push_str(&format!("\\u{{{:04x}}}", c as u32));
            }
            // Other control characters (except normal newline/tab)
            c if c.is_control() && c != '\n' && c != '\t' && c != '\r' => {
                out.push_str(&format!("\\u{{{:04x}}}", c as u32));
            }
            // Normal printable character
            c => out.push(c),
        }
    }

    out
}

/// Formats a list of rows as a simple aligned terminal table.
pub fn render_table(headers: &[&str], rows: &[Vec<String>]) -> String {
    let mut col_widths: Vec<usize> = headers.iter().map(|h| h.len()).collect();

    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            if i < col_widths.len() {
                col_widths[i] = col_widths[i].max(cell.len());
            }
        }
    }

    let mut out = String::new();

    // Header row
    for (i, h) in headers.iter().enumerate() {
        out.push_str(&format!("{:<width$}  ", h, width = col_widths[i]));
    }
    out.push('\n');

    // Separator
    for w in &col_widths {
        out.push_str(&format!("{:-<width$}  ", "", width = w));
    }
    out.push('\n');

    // Body rows
    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            let escaped = escape_terminal_string(cell);
            out.push_str(&format!("{:<width$}  ", escaped, width = col_widths[i]));
        }
        out.push('\n');
    }

    out
}
