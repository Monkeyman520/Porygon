use std::io::{self, Read, Write};
use thiserror::Error;

pub const DEFAULT_MAX_FRAME_BYTES: usize = 16 * 1024 * 1024; // 16 MiB pre-allocation limit
pub const DEFAULT_MAX_JSON_DEPTH: usize = 64;               // Bounded JSON nesting limit

#[derive(Debug, Error)]
pub enum FramingError {
    #[error("Frame length {0} exceeds pre-allocation limit {1}")]
    FrameTooLarge(usize, usize),
    #[error("Frame length is zero")]
    EmptyFrame,
    #[error("I/O error during frame read/write: {0}")]
    Io(#[from] io::Error),
    #[error("JSON deserialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("JSON nesting depth {0} exceeds limit {1}")]
    MaxDepthExceeded(usize, usize),
}

/// Checks the structural nesting depth of a byte slice representing JSON without full heap allocation.
pub fn validate_json_depth(bytes: &[u8], max_depth: usize) -> Result<(), FramingError> {
    let mut depth = 0;
    let mut in_string = false;
    let mut escaped = false;

    for &b in bytes {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
        } else {
            match b {
                b'"' => in_string = true,
                b'{' | b'[' => {
                    depth += 1;
                    if depth > max_depth {
                        return Err(FramingError::MaxDepthExceeded(depth, max_depth));
                    }
                }
                b'}' | b']' => {
                    if depth > 0 {
                        depth -= 1;
                    }
                }
                _ => {}
            }
        }
    }

    Ok(())
}

/// Reads a 4-byte big-endian length-prefixed frame with pre-allocation limits (Spec §20).
pub fn read_frame<R: Read>(
    reader: &mut R,
    max_frame_bytes: usize,
) -> Result<Vec<u8>, FramingError> {
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf)?;
    let length = u32::from_be_bytes(len_buf) as usize;

    if length == 0 {
        return Err(FramingError::EmptyFrame);
    }

    if length > max_frame_bytes {
        return Err(FramingError::FrameTooLarge(length, max_frame_bytes));
    }

    // Allocate bounded buffer only after length validation passes
    let mut buffer = vec![0u8; length];
    reader.read_exact(&mut buffer)?;

    Ok(buffer)
}

/// Writes a 4-byte big-endian length-prefixed frame.
pub fn write_frame<W: Write>(writer: &mut W, payload: &[u8]) -> Result<(), FramingError> {
    let length = payload.len() as u32;
    writer.write_all(&length.to_be_bytes())?;
    writer.write_all(payload)?;
    writer.flush()?;
    Ok(())
}
