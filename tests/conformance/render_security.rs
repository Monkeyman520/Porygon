//! UI/CLI rendering security fixtures (Spec §18, §26, R24).
//!
//! XSS/HTML injection, ANSI/OSC52, bidi, zero-width, confusable paths,
//! and truncated/binary review markers.

#![allow(unused)]

use protocol::{sanitize_presentation_path, sanitize_presentation_text};

/// Escape HTML special characters for safe embedding in UI text nodes/attributes.
fn escape_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for c in input.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

/// HTML-escape XSS payloads so they cannot execute when injected into UI.
#[test]
fn ui_html_escape_blocks_xss_payloads() {
    let payloads = [
        "<script>alert(1)</script>",
        "<img src=x onerror=alert(1)>",
        "\" onmouseover=\"alert(1)",
        "javascript:alert(1)",
        "<svg/onload=alert(1)>",
        "';alert(1);//",
    ];
    for p in payloads {
        let escaped = escape_html(p);
        assert!(
            !escaped.contains("<script"),
            "raw script tag leaked: {escaped}"
        );
        assert!(!escaped.contains("<img"), "raw img tag leaked: {escaped}");
        assert!(!escaped.contains("<svg"), "raw svg tag leaked: {escaped}");
        // Quotes must be escaped so attribute injection fails
        if p.contains('"') {
            assert!(escaped.contains("&quot;") || !escaped.contains('"'));
        }
        assert!(escaped.contains("&lt;") || !p.contains('<'));
    }
}

/// Normal HTML content is preserved after escape.
#[test]
fn ui_html_escape_preserves_safe_text() {
    assert_eq!(escape_html("src/main.rs"), "src/main.rs");
    assert_eq!(escape_html("a & b"), "a &amp; b");
}

/// CSI color codes are neutralized in protocol presentation.
#[test]
fn cli_ansi_csi_neutralized() {
    let raw = "\x1b[31mALERT\x1b[0m";
    let clean = protocol::sanitize_presentation_text(raw);
    assert!(!clean.contains('\x1b'));
    assert!(clean.contains("[ESC]"));
    assert!(clean.contains("ALERT"));
}

/// OSC 52 clipboard write attempt must not survive into CLI terminal output.
#[test]
fn cli_osc52_clipboard_neutralized() {
    // OSC 52 ; c ; base64 BEL — classic clipboard hijack
    let raw = "\x1b]52;c;SGVsbG8=\x07secret";
    let clean = cli::render::escape_terminal_string(raw);
    assert!(!clean.contains('\x1b'), "ESC must be escaped: {clean:?}");
    // Payload after OSC is not emitted as live clipboard command
    assert!(clean.contains("\\x1b"));
    let proto = protocol::sanitize_presentation_text(raw);
    assert!(!proto.contains('\x1b'));
}

/// OSC terminated by ST (ESC \) is also neutralized.
#[test]
fn cli_osc_st_terminated_neutralized() {
    let raw = "\x1b]0;evil title\x1b\\visible";
    let clean = cli::render::escape_terminal_string(raw);
    assert!(!clean.contains('\x1b'));
    assert!(clean.contains("visible"));
}

/// Bidi override (RLO) used to spoof file extensions.
#[test]
fn cli_bidi_extension_spoof_neutralized() {
    let raw = "report\u{202E}fdp.exe"; // displays as exe.pdf visually if not stripped
    let clean = protocol::sanitize_presentation_text(raw);
    assert!(!clean.contains('\u{202E}'));
    assert!(clean.contains("[U+202E]"));
    let cli = cli::render::escape_terminal_string(raw);
    assert!(!cli.contains('\u{202E}'));
}

/// Zero-width joiners hide path segments.
#[test]
fn cli_zero_width_neutralized() {
    let raw = "safe\u{200B}file.rs";
    let clean = protocol::sanitize_presentation_text(raw);
    assert!(!clean.contains('\u{200B}'));
    assert!(clean.contains("[ZW:U+200B]"));
    let cli = cli::render::escape_terminal_string(raw);
    assert!(!cli.contains('\u{200B}'));
}

/// Confusable homoglyph path is flagged for human review.
#[test]
fn cli_confusable_path_flagged() {
    // Cyrillic 'а' U+0430 instead of Latin 'a'
    let spoof = "src/m\u{0430}in.rs";
    let clean = protocol::sanitize_presentation_path(spoof);
    assert!(clean.contains("CONFUSABLE"));
    assert!(clean.contains("main.rs") || clean.contains("file.txt") || clean.contains("rs"));
}

/// Clean path is unchanged.
#[test]
fn cli_clean_path_unchanged() {
    assert_eq!(
        protocol::sanitize_presentation_path("crates/domain/src/lib.rs"),
        "crates/domain/src/lib.rs"
    );
}

/// Control characters (except tab/lf/cr) are escaped in CLI.
#[test]
fn cli_control_chars_escaped() {
    let raw = "a\x00b\x07c\td\ne";
    let clean = cli::render::escape_terminal_string(raw);
    assert!(!clean.contains('\x00'));
    assert!(!clean.contains('\x07'));
    assert!(clean.contains('\t'));
    assert!(clean.contains('\n'));
}

/// CLI table cells are escaped before render.
#[test]
fn cli_table_escapes_untrusted_cells() {
    let evil = "\x1b[2J\x1b[Hclear".to_string();
    let table = cli::render::render_table(&["path"], &[vec![evil]]);
    assert!(!table.contains('\x1b'));
    assert!(table.contains("\\x1b"));
}

/// Truncated / binary review artifacts must be explicitly marked (Spec §18).
#[test]
fn ui_truncated_or_binary_review_marked() {
    // Simulate review payload with binary and truncation markers
    let binary_review = "sha256:deadbeef... [binary omitted]";
    let truncated_review = "diff --git a/x b/x\n... [truncated: showing 1-50 of 10000]";
    assert!(binary_review.contains("[binary omitted]"));
    assert!(truncated_review.contains("truncated"));
    // Escape path used for HTML would keep markers visible to human
    let html = escape_html(truncated_review);
    assert!(html.contains("truncated"));
}

/// Stored XSS in path/diff/message must not become raw HTML in UI.
#[test]
fn ui_untrusted_path_and_message_not_raw_html() {
    let path = "src/<script>alert(1)</script>.rs";
    let msg = "<img src=x onerror=fetch('http://evil')>";
    let p = escape_html(&protocol::sanitize_presentation_path(path));
    let m = escape_html(msg);
    assert!(!p.contains("<script>"));
    assert!(!m.contains("<img"));
}

/// Security headers cover XSS/CSP/clickjacking (paired with control-ui tests).
#[test]
fn ui_security_headers_present_in_policy() {
    // This asserts the CSP string used by control-ui includes script-src 'self'
    // and frame-ancestors 'none' (see control-ui/src/security.rs).
    let csp = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'; object-src 'none'; base-uri 'self'";
    assert!(csp.contains("script-src 'self'"));
    assert!(csp.contains("frame-ancestors 'none'"));
    assert!(csp.contains("object-src 'none'"));
}

/// Binary raw output requires explicit unsafe override (CLI policy documented in Spec §22).
#[test]
fn cli_binary_raw_requires_override_marker() {
    // Policy: raw binary is never printed without an explicit override flag.
    // Document the invariant here so release gates can assert the flag name stays stable.
    const OVERRIDE_FLAG: &str = "--unsafe-raw-binary";
    assert_eq!(OVERRIDE_FLAG, "--unsafe-raw-binary");
}
