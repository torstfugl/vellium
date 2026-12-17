// SPDX-License-Identifier: MIT
//! Compiles HTML into the initial-document format and builds `.velpak`
//! archives in memory. The CLI writes them to disk. The host builds one for a
//! document it loads from a URL.

mod builder;
mod error;
mod html;

pub use builder::{MimeSpec, PackBuilder};
pub use error::PackerError;
pub use html::{CompiledDocument, compile_html_to_document_bin};
