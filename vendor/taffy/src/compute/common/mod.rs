//! Generic code that is shared between multiple layout algorithms
pub(crate) mod alignment;
pub(crate) mod content_limits;
pub(crate) mod sizing_keyword;
pub(crate) mod table;

#[cfg(feature = "content_size")]
pub(crate) mod scrollable_overflow;
