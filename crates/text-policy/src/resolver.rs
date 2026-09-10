use crate::editorconfig::EditorConfigResolver;
use crate::git_attributes::GitAttributesResolver;
use ec4rs::property::EndOfLine;
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum PolicyResolutionError {
    #[error("EditorConfig error: {0}")]
    EditorConfig(#[from] crate::editorconfig::EditorConfigError),
    #[error("GitAttributes error: {0}")]
    GitAttributes(#[from] crate::git_attributes::GitAttributesError),
    #[error("Charset decode/encode round-trip error for {encoding}: {reason}")]
    CharsetRoundTripError { encoding: String, reason: String },
    #[error(
        "Whole-file replacement of mixed-EOL content rejected without explicit normalization decision"
    )]
    MixedEolRequiresExplicitNormalization,
}

/// Concrete target line ending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetEol {
    Lf,
    Crlf,
}

impl TargetEol {
    pub fn as_bytes(&self) -> &'static [u8] {
        match self {
            Self::Lf => b"\n",
            Self::Crlf => b"\r\n",
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Lf => "lf",
            Self::Crlf => "crlf",
        }
    }
}

/// Source attribution for an EOL decision (Spec §12, R9).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EolDecisionSource {
    BinaryOrNoText,
    EditorConfig,
    GitAttributesEol,
    GitCoreAutoCrlf,
    GitCoreEol,
    PreservedExisting,
    DefaultNewText,
}

impl EolDecisionSource {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::BinaryOrNoText => "binary_or_no_text",
            Self::EditorConfig => "editorconfig",
            Self::GitAttributesEol => "gitattributes_eol",
            Self::GitCoreAutoCrlf => "git_core_autocrlf",
            Self::GitCoreEol => "git_core_eol",
            Self::PreservedExisting => "preserved_existing",
            Self::DefaultNewText => "default_new_text",
        }
    }
}

/// The evaluated text format decision for a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextFormatDecision {
    pub is_binary: bool,
    pub target_eol: Option<TargetEol>,
    pub eol_source: EolDecisionSource,
    pub insert_final_newline: Option<bool>,
    pub charset: Option<String>,
}

/// Unified decision engine implementing the exact spec precedence hierarchy (Spec §12).
pub struct TextPolicyEngine {
    workspace_root: PathBuf,
    ec_resolver: EditorConfigResolver,
    git_resolver: GitAttributesResolver,
}

impl TextPolicyEngine {
    pub fn new(workspace_root: impl AsRef<Path>) -> Self {
        let root = workspace_root.as_ref().to_path_buf();
        Self {
            workspace_root: root.clone(),
            ec_resolver: EditorConfigResolver::new(&root),
            git_resolver: GitAttributesResolver::new(&root),
        }
    }

    /// Returns the workspace root path.
    pub fn workspace_root(&self) -> &Path {
        &self.workspace_root
    }

    /// Validates a single path against explicit conflicts between EditorConfig and .gitattributes.
    pub fn validate_path(
        &self,
        relative_path: &Path,
    ) -> Result<(), crate::validator::ConflictValidationError> {
        crate::validator::validate_path_conflict(&self.ec_resolver, &self.git_resolver, relative_path)
    }

    /// Validates all paths in a batch manifest to ensure no unresolvable conflicts exist before sealing.
    pub fn validate_manifest<'a, I>(
        &self,
        paths: I,
    ) -> Result<(), crate::validator::ConflictValidationError>
    where
        I: IntoIterator<Item = &'a Path>,
    {
        for path in paths {
            self.validate_path(path)?;
        }
        Ok(())
    }

    /// Resolves the text format decision for a file given its content and whether it is new.
    pub fn resolve(
        &self,
        relative_path: &Path,
        content: &[u8],
        existing_content: Option<&[u8]>,
    ) -> Result<TextFormatDecision, PolicyResolutionError> {
        // 1. Binary check and Git `-text` check:
        // Binary content and paths with Git `-text` receive no text normalization.
        let git_attrs = self.git_resolver.resolve_for_path(relative_path)?;
        let is_binary = is_binary_content(content) || git_attrs.text.as_deref() == Some("false");

        if is_binary {
            return Ok(TextFormatDecision {
                is_binary: true,
                target_eol: None,
                eol_source: EolDecisionSource::BinaryOrNoText,
                insert_final_newline: None,
                charset: None,
            });
        }

        // 2. EditorConfig end_of_line is the writer target when present.
        let ec_props = self.ec_resolver.resolve_for_path(relative_path)?;

        let mut target_eol = None;
        let mut eol_source = EolDecisionSource::DefaultNewText;

        if let Some(ec_eol) = ec_props.end_of_line {
            target_eol = match ec_eol {
                EndOfLine::Lf => Some(TargetEol::Lf),
                EndOfLine::CrLf => Some(TargetEol::Crlf),
                EndOfLine::Cr => None, // CR alone unsupported in modern runtime
            };
            eol_source = EolDecisionSource::EditorConfig;
        }

        // 3. If EditorConfig does not set EOL, use Git path `eol` -> `core.autocrlf` -> `core.eol`.
        if target_eol.is_none() {
            if let Some(ref geol) = git_attrs.eol {
                target_eol = match geol.to_lowercase().as_str() {
                    "lf" => Some(TargetEol::Lf),
                    "crlf" => Some(TargetEol::Crlf),
                    _ => None,
                };
                if target_eol.is_some() {
                    eol_source = EolDecisionSource::GitAttributesEol;
                }
            }
        }

        if target_eol.is_none() {
            if let Some(ref autocrlf) = git_attrs.core_autocrlf {
                target_eol = match autocrlf.to_lowercase().as_str() {
                    "true" => Some(TargetEol::Crlf),
                    "input" => Some(TargetEol::Lf),
                    _ => None,
                };
                if target_eol.is_some() {
                    eol_source = EolDecisionSource::GitCoreAutoCrlf;
                }
            }
        }

        if target_eol.is_none() {
            if let Some(ref ceol) = git_attrs.core_eol {
                target_eol = match ceol.to_lowercase().as_str() {
                    "lf" => Some(TargetEol::Lf),
                    "crlf" => Some(TargetEol::Crlf),
                    "native" => {
                        if cfg!(windows) {
                            Some(TargetEol::Crlf)
                        } else {
                            Some(TargetEol::Lf)
                        }
                    }
                    _ => None,
                };
                if target_eol.is_some() {
                    eol_source = EolDecisionSource::GitCoreEol;
                }
            }
        }

        // 4. If neither system resolves an EOL, an existing file keeps its current format.
        if target_eol.is_none()
            && let Some(existing) = existing_content
        {
            if let Some(existing_eol) = detect_predominant_eol(existing) {
                target_eol = Some(existing_eol);
                eol_source = EolDecisionSource::PreservedExisting;
            }
        }

        // 5. New text files default to UTF-8 without BOM and LF.
        if target_eol.is_none() {
            target_eol = Some(TargetEol::Lf);
            eol_source = EolDecisionSource::DefaultNewText;
        }

        // Charset & Final newline
        let charset = ec_props.charset.map(|c| match c {
            ec4rs::property::Charset::Latin1 => "latin1".to_string(),
            ec4rs::property::Charset::Utf8 => "utf-8".to_string(),
            ec4rs::property::Charset::Utf8Bom => "utf-8".to_string(),
            ec4rs::property::Charset::Utf16Be => "utf-16be".to_string(),
            ec4rs::property::Charset::Utf16Le => "utf-16le".to_string(),
        });
        let insert_final_newline = ec_props.insert_final_newline;

        Ok(TextFormatDecision {
            is_binary: false,
            target_eol,
            eol_source,
            insert_final_newline,
            charset,
        })
    }

    /// Applies the text format decision to content (normalizing EOL, inserting final newline, validating charset).
    pub fn apply_format(
        &self,
        decision: &TextFormatDecision,
        content: &[u8],
        is_whole_file_replacement: bool,
    ) -> Result<Vec<u8>, PolicyResolutionError> {
        if decision.is_binary {
            return Ok(content.to_vec());
        }

        // Spec §12: "Patch edits preserve untouched mixed line terminators.
        // Whole-file replacement of mixed-EOL content requires an explicit normalization decision."
        if is_mixed_eol(content) {
            if is_whole_file_replacement
                && decision.eol_source == EolDecisionSource::PreservedExisting
            {
                return Err(PolicyResolutionError::MixedEolRequiresExplicitNormalization);
            } else if !is_whole_file_replacement {
                // For partial/patch edits with mixed EOL, preserve untouched lines
                return Ok(content.to_vec());
            }
        }
        // Determine source and target encoding
        let encoding = if let Some(ref cs) = decision.charset {
            encoding_rs::Encoding::for_label(cs.as_bytes()).unwrap_or(encoding_rs::UTF_8)
        } else {
            encoding_rs::UTF_8
        };

        // 1. Decode input bytes into Rust UTF-8 String using target encoding
        let (decoded_cow, _actual_enc, malformed) = encoding.decode(content);
        if malformed {
            return Err(PolicyResolutionError::CharsetRoundTripError {
                encoding: decision
                    .charset
                    .clone()
                    .unwrap_or_else(|| "utf-8".to_string()),
                reason: "Content contains bytes that cannot be decoded in target charset"
                    .to_string(),
            });
        }
        let mut text = decoded_cow.into_owned();

        // 2. Normalize EOL if specified
        if let Some(eol) = decision.target_eol {
            // First normalize any CRLF to LF
            let lf_normalized = text.replace("\r\n", "\n");
            // Then replace LF with target EOL
            text = match eol {
                TargetEol::Lf => lf_normalized,
                TargetEol::Crlf => lf_normalized.replace('\n', "\r\n"),
            };
        }

        // 3. Apply insert_final_newline if specified
        if let Some(true) = decision.insert_final_newline {
            let eol_str = decision.target_eol.map(|e| e.as_str()).unwrap_or("lf");
            let nl = if eol_str == "crlf" { "\r\n" } else { "\n" };
            if !text.is_empty() && !text.ends_with('\n') && !text.ends_with('\r') {
                text.push_str(nl);
            }
        }

        // 4. Encode back to target encoding and verify round-trip
        let (reencoded, _enc, unmappable) = encoding.encode(&text);
        if unmappable {
            return Err(PolicyResolutionError::CharsetRoundTripError {
                encoding: decision
                    .charset
                    .clone()
                    .unwrap_or_else(|| "utf-8".to_string()),
                reason: "Text contains characters that cannot be encoded in target charset"
                    .to_string(),
            });
        }

        Ok(reencoded.to_vec())
    }
}

pub fn is_binary_content(bytes: &[u8]) -> bool {
    bytes.iter().take(8192).any(|&b| b == 0)
}

pub fn is_mixed_eol(bytes: &[u8]) -> bool {
    let mut has_crlf = false;
    let mut has_lf = false;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
            has_crlf = true;
            i += 2;
        } else if bytes[i] == b'\n' {
            has_lf = true;
            i += 1;
        } else {
            i += 1;
        }
    }
    has_crlf && has_lf
}

pub fn detect_predominant_eol(bytes: &[u8]) -> Option<TargetEol> {
    let mut crlf_count = 0;
    let mut lf_count = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
            crlf_count += 1;
            i += 2;
        } else if bytes[i] == b'\n' {
            lf_count += 1;
            i += 1;
        } else {
            i += 1;
        }
    }
    if crlf_count > lf_count {
        Some(TargetEol::Crlf)
    } else if lf_count > 0 || crlf_count > 0 {
        Some(TargetEol::Lf)
    } else {
        None
    }
}

/// Decodes and re-encodes bytes using `encoding_rs` to guarantee round-trip validity.
pub fn verify_and_encode_charset(
    bytes: &[u8],
    charset_name: &str,
) -> Result<Vec<u8>, PolicyResolutionError> {
    let encoding =
        encoding_rs::Encoding::for_label(charset_name.as_bytes()).unwrap_or(encoding_rs::UTF_8);
    let (decoded, _enc, malformed) = encoding.decode(bytes);
    if malformed {
        return Err(PolicyResolutionError::CharsetRoundTripError {
            encoding: charset_name.to_string(),
            reason: "Content contains bytes that cannot be decoded in target charset".to_string(),
        });
    }

    let (reencoded, _enc, unmappable) = encoding.encode(&decoded);
    if unmappable {
        return Err(PolicyResolutionError::CharsetRoundTripError {
            encoding: charset_name.to_string(),
            reason:
                "Decoded text contains characters that cannot be re-encoded into target charset"
                    .to_string(),
        });
    }

    Ok(reencoded.to_vec())
}
