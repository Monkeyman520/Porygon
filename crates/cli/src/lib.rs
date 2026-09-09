//! Trusted Control CLI and query client (Spec §21.2, §22, T0015).

pub mod client;
pub mod commands;
pub mod service;
pub use service::*;
pub mod render;

pub use client::*;
pub use commands::*;
pub use render::*;
