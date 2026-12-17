// SPDX-License-Identifier: MIT

use thiserror::Error;
use vellium_journal::WriteError;
use vellium_types::pack::PackFormatError;

#[derive(Debug, Error)]
pub enum PackerError {
    #[error(
        "invalid pack path {path:?}: must start with '/' and have no empty, '.', '..', '\\', or NUL components"
    )]
    InvalidPackPath { path: String },

    #[error("duplicate pack entry path {path:?}")]
    DuplicatePackPath { path: String },

    #[error("pack entry exceeds u32 limits: {reason}")]
    SizeOverflow { reason: &'static str },

    #[error("invalid pack format: {0}")]
    PackFormat(#[from] PackFormatError),

    #[error("invalid pack structure: {0}")]
    PackValidation(String),

    #[error("journal write error: {0}")]
    JournalWrite(#[from] WriteError),
}
