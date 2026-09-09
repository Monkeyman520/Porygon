use protocol::sanitize_presentation_path;
use publisher::CanonicalReviewItem;
use serde::{Deserialize, Serialize};

/// Formatted visual diff segment with highlighting markers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenderedDiffLine {
    pub line_number: Option<usize>,
    pub prefix: char,
    pub content: String,
    pub has_confusables: bool,
    pub has_bidi_overrides: bool,
}

/// Rendered file diff view with anti-confusion annotations and truncation alerts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenderedFileDiff {
    pub display_path: String,
    pub original_path: String,
    pub change_type: String,
    pub is_binary: bool,
    pub is_truncated: bool,
    pub has_confusables: bool,
    pub has_bidi_overrides: bool,
    pub lines: Vec<RenderedDiffLine>,
    pub warning_badge: Option<String>,
}

pub struct DiffViewer;

impl DiffViewer {
    /// Renders a review item into a sanitized, anti-confusion visual diff representation.
    pub fn render_item(item: &CanonicalReviewItem, diff_content: Option<&str>) -> RenderedFileDiff {
        let original_path_str = item.original_path.to_string_lossy().to_string();
        let display_path = sanitize_presentation_path(&original_path_str);

        let has_confusables = display_path.contains("[CONFUSABLE:");
        let has_bidi_overrides = display_path.contains("[U+202")
            || original_path_str
                .chars()
                .any(|c| ('\u{202a}'..='\u{202e}').contains(&c));

        let warning_badge = if item.is_binary {
            Some("BINARY CONTENT (UNRENDERED)".to_string())
        } else if item.is_truncated {
            Some("DIFF TRUNCATED (EXCEEDS DISPLAY BOUNDS)".to_string())
        } else if has_bidi_overrides {
            Some("SECURITY ALERT: BIDIRECTIONAL TEXT OVERRIDE DETECTED".to_string())
        } else if has_confusables {
            Some("SECURITY ALERT: HOMOGLYPH CONFUSABLE CHARACTERS DETECTED".to_string())
        } else {
            None
        };

        let mut lines = Vec::new();
        if let Some(content) = diff_content {
            for (idx, line) in content.lines().enumerate() {
                let first_char = line.chars().next().unwrap_or(' ');
                let clean_line = protocol::sanitize_presentation_text(line);
                let line_has_confusables = clean_line.contains("[CONFUSABLE:");
                let line_has_bidi = clean_line.contains("[U+202");

                lines.push(RenderedDiffLine {
                    line_number: Some(idx + 1),
                    prefix: first_char,
                    content: clean_line,
                    has_confusables: line_has_confusables,
                    has_bidi_overrides: line_has_bidi,
                });
            }
        }

        RenderedFileDiff {
            display_path,
            original_path: original_path_str,
            change_type: format!("{:?}", item.change_type),
            is_binary: item.is_binary,
            is_truncated: item.is_truncated,
            has_confusables,
            has_bidi_overrides,
            lines,
            warning_badge,
        }
    }

    /// Renders an HTML-safe preview string for web view.
    pub fn render_html(diff: &RenderedFileDiff) -> String {
        let mut html = String::new();
        html.push_str("<div class=\"file-diff-card\">\n");
        html.push_str(&format!(
            "  <div class=\"file-header\"><span class=\"file-path\">{}</span>",
            html_escape(&diff.display_path)
        ));

        if let Some(badge) = &diff.warning_badge {
            html.push_str(&format!(
                " <span class=\"warning-badge badge-alert\">{}</span>",
                html_escape(badge)
            ));
        }

        html.push_str("</div>\n");

        if diff.is_binary {
            html.push_str("  <div class=\"binary-notice\">Binary content cannot be visually diffed. Exceptional consent required for publication.</div>\n");
        } else if diff.is_truncated {
            html.push_str("  <div class=\"truncation-notice\">Diff truncated to bounded size. Exceptional consent required for publication.</div>\n");
        }

        html.push_str("  <pre class=\"diff-lines\">\n");
        for line in &diff.lines {
            let class_name = match line.prefix {
                '+' => "diff-line-add",
                '-' => "diff-line-del",
                _ => "diff-line-ctx",
            };
            html.push_str(&format!(
                "    <div class=\"line {}\">{}</div>\n",
                class_name,
                html_escape(&line.content)
            ));
        }
        html.push_str("  </pre>\n</div>\n");
        html
    }
}

fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            other => out.push(other),
        }
    }
    out
}
