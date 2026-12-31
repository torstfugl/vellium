// SPDX-License-Identifier: MIT
//! Types every Vellium crate shares.
//!
//! One module per boundary between crates. A change to a module affects the
//! crates on both sides of it.

#![forbid(unsafe_code)]

pub mod a11y;
pub mod engine;
pub mod file;
pub mod fragment;
pub mod geometry;
pub mod host;
pub mod id;
pub mod journal;
pub mod native;
pub mod pack;
pub mod pages;
pub mod render;
pub mod scroll;

pub use geometry::{Point, Rect, Size};
pub use id::{DocumentId, DocumentNode, NodeId};
pub use scroll::ScrollOffset;
