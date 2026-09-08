//! Versioned protocol result envelopes, error taxonomy, and safe presentation rendering.

pub mod envelope;
pub mod error;
pub mod sanitize;

pub use envelope::*;
pub use error::*;
pub use sanitize::*;
