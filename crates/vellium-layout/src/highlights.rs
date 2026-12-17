// SPDX-License-Identifier: MIT

use style::selector_parser::HighlightName;
use vellium_mirror::HighlightRange;
use vellium_types::{NodeId, engine::EngineError};

/// Decodes `[name, start node, start offset, end node, end offset]` entries.
pub(crate) fn parse(ranges: &str) -> Result<Vec<HighlightRange>, EngineError> {
    let ranges: Vec<(String, u32, u32, u32, u32)> = serde_json::from_str(ranges)
        .map_err(|error| EngineError::Resource(format!("highlight ranges: {error}")))?;
    Ok(ranges
        .into_iter()
        .map(|(name, start, from, end, to)| HighlightRange {
            name: HighlightName::new(&name),
            start: (NodeId::from_raw(start), from),
            end: (NodeId::from_raw(end), to),
        })
        .collect())
}
