// SPDX-License-Identifier: MIT

use cssparser::Parser;
use style::{media_queries::MediaList, parser::ParserContext, queries::QueryCondition};
use vellium_types::engine::{Contrast, MediaState};

/// Features not represented by the pinned Servo Device's MediaData. Resolve
/// their parsed leaves before Stylo evaluates the rest of the media AST.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Preferences {
    reduced_motion: bool,
    contrast: Contrast,
}

impl From<&MediaState> for Preferences {
    fn from(state: &MediaState) -> Self {
        Self {
            reduced_motion: state.reduced_motion,
            contrast: state.contrast,
        }
    }
}

impl Preferences {
    pub fn resolve(self, media: &mut MediaList, context: &mut ParserContext<'_>) {
        for query in &mut media.media_queries {
            if let Some(condition) = &mut query.condition {
                self.resolve_condition(condition, context);
            }
        }
    }

    fn resolve_condition(self, condition: &mut QueryCondition, context: &mut ParserContext<'_>) {
        match condition {
            QueryCondition::InParens(inner) | QueryCondition::Not(inner) => {
                self.resolve_condition(inner, context)
            }
            QueryCondition::Operation(parts, _) => {
                for part in parts {
                    self.resolve_condition(part, context);
                }
            }
            QueryCondition::GeneralEnclosed(css, ..) if let Some(value) = self.feature(css) => {
                let query = if value {
                    "(min-width: 0px)"
                } else {
                    "(width < 0px)"
                };
                if let Some(replacement) = MediaList::parse(context, &mut Parser::new(query))
                    .media_queries
                    .pop()
                    .and_then(|query| query.condition)
                {
                    *condition = replacement;
                }
            }
            _ => {}
        }
    }

    fn feature(self, css: &str) -> Option<bool> {
        let mut parser = Parser::new(css);
        if !matches!(parser.next(), Ok(cssparser::Token::ParenthesisBlock)) {
            return None;
        }
        let matched = parser
            .parse_nested_block(|input| {
                let name = input.expect_ident()?.to_ascii_lowercase();
                let state = if input.is_exhausted() {
                    None
                } else {
                    input.expect_colon()?;
                    if let Ok(number) = input.try_parse(|input| input.expect_integer()) {
                        return Ok(counted(&name, number));
                    }
                    Some(input.expect_ident()?.to_ascii_lowercase())
                };
                let matched = match (name.as_str(), state.as_deref()) {
                    ("prefers-reduced-motion", None | Some("reduce")) => Some(self.reduced_motion),
                    ("prefers-reduced-motion", Some("no-preference")) => Some(!self.reduced_motion),
                    ("prefers-contrast", None) => Some(self.contrast != Contrast::NoPreference),
                    ("prefers-contrast", Some("no-preference")) => {
                        Some(self.contrast == Contrast::NoPreference)
                    }
                    ("prefers-contrast", Some("more")) => Some(self.contrast == Contrast::More),
                    ("prefers-contrast", Some("less")) => Some(self.contrast == Contrast::Less),
                    ("prefers-contrast", Some("custom")) => Some(self.contrast == Contrast::Custom),
                    (name, state) => fixed(name, state),
                };
                Ok::<_, cssparser::ParseError<()>>(matched)
            })
            .ok()?;
        parser.expect_exhausted().ok()?;
        matched
    }
}

/// The features that are the same in every window, as in Chromium on a desktop.
/// Vellium does not replace the colors of a page, so none are forced.
fn fixed(name: &str, state: Option<&str>) -> Option<bool> {
    // The value that matches, whether the feature alone does, and the other values.
    let (value, alone, others): (_, _, &[&str]) = match name {
        "forced-colors" => ("none", false, &["active"]),
        "prefers-reduced-transparency" => ("no-preference", false, &["reduce"]),
        "update" => ("fast", true, &["none", "slow"]),
        "scripting" => ("enabled", true, &["none", "initial-only"]),
        "display-mode" => (
            "browser",
            true,
            &[
                "fullscreen",
                "standalone",
                "minimal-ui",
                "picture-in-picture",
            ],
        ),
        "dynamic-range" => ("standard", true, &["high"]),
        "color-gamut" => ("srgb", true, &["p3", "rec2020"]),
        "overflow-block" => ("scroll", true, &["none", "paged"]),
        "overflow-inline" => ("scroll", true, &["none"]),
        "color" | "-webkit-transform-3d" if state.is_none() => return Some(true),
        "color-index" | "monochrome" | "grid" if state.is_none() => return Some(false),
        _ => return None,
    };
    match state {
        None => Some(alone),
        Some(state) if state == value => Some(true),
        Some(state) => others.contains(&state).then_some(false),
    }
}

/// The features with a number: 8 bits for each color, and none for the kinds of
/// screens that are gone.
fn counted(name: &str, number: i32) -> Option<bool> {
    let (name, holds): (_, fn(i32, i32) -> bool) = if let Some(name) = name.strip_prefix("min-") {
        (name, |own, number| own >= number)
    } else if let Some(name) = name.strip_prefix("max-") {
        (name, |own, number| own <= number)
    } else {
        (name, |own, number| own == number)
    };
    match name {
        "color" => Some(holds(8, number)),
        "color-index" | "monochrome" | "grid" => Some(holds(0, number)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_the_features_that_are_the_same_everywhere() {
        let preferences = Preferences::default();
        for (query, expected) in [
            ("(forced-colors)", Some(false)),
            ("(forced-colors: none)", Some(true)),
            ("(forced-colors: active)", Some(false)),
            ("(forced-colors: other)", None),
            ("(update: fast)", Some(true)),
            ("(scripting)", Some(true)),
            ("(scripting: none)", Some(false)),
            ("(color)", Some(true)),
            ("(min-color: 8)", Some(true)),
            ("(min-color: 9)", Some(false)),
            ("(monochrome)", Some(false)),
            ("(max-monochrome: 0)", Some(true)),
            ("(grid: 1)", Some(false)),
            ("(device-posture: folded)", None),
        ] {
            assert_eq!(preferences.feature(query), expected, "{query}");
        }
    }
}
