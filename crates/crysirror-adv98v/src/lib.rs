// SPDX-License-Identifier: MPL-2.0
//! IDES / Tuneup **Adv98V** (PC-9801) native engine adapter (`adopt` mode).
//!
//! Reusable decoders (`fdi`, `gpc`, `script`, `uso`) have no VM or device
//! dependencies and can be used independently. When the `runtime` feature is
//! enabled, [`adapter`] connects the resumable [`vm::Vm`] to CrySirror's host
//! scene layers, text, input and client storage.
#![forbid(unsafe_code)]

pub use crysirror_pc98::{fdi, gpc, hh, uso};
pub mod script;
pub mod vfs;
pub mod vm;

#[cfg(feature = "runtime")]
pub mod adapter;

#[cfg(feature = "runtime")]
pub use adapter::{Adv98vVm, Config, register};

/// Adapter identifier used in project files and the launcher registry.
pub const ENGINE_ID: &str = "adv98v";

/// Native PC-9801 canvas resolution used by Adv98V.
pub const CANVAS_WIDTH: u32 = 640;
pub const CANVAS_HEIGHT: u32 = 400;
