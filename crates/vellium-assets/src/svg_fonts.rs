// SPDX-License-Identifier: MIT
//! The fonts an SVG image draws text with: the ones embedded in its style
//! sheets, then the system's. An image cannot reach the page's fonts.

use std::sync::{Arc, OnceLock};

use base64::Engine as _;
use resvg::usvg::fontdb::{Database, Language, Source};

/// An empty database where the image has no text, so the system's fonts stay unread.
pub(crate) fn for_image(svg: &[u8]) -> Arc<Database> {
    static SYSTEM: OnceLock<Database> = OnceLock::new();
    let mut fonts = Database::new();
    if !contains(svg, b"<text") {
        return Arc::new(fonts);
    }
    let css = std::str::from_utf8(svg).unwrap_or_default();
    for rule in css.split("@font-face").skip(1) {
        let rule = rule.split_once('{').map_or("", |(_, rest)| rest);
        let rule = rule.split_once('}').map_or(rule, |(block, _)| block);
        embed(rule, &mut fonts);
    }
    let system = SYSTEM.get_or_init(|| {
        let mut fonts = Database::new();
        fonts.load_system_fonts();
        fonts
    });
    for face in system.faces() {
        fonts.push_face_info(face.clone());
    }
    Arc::new(fonts)
}

fn contains(bytes: &[u8], needle: &[u8]) -> bool {
    bytes.windows(needle.len()).any(|window| window == needle)
}

/// Add an `@font-face` rule's data URL font under the family name the rule gives it.
fn embed(rule: &str, fonts: &mut Database) -> Option<()> {
    let family = rule.split_once("font-family")?.1.split_once(':')?.1;
    let family = family.split(';').next()?.trim().trim_matches(['"', '\'']);
    let source = rule.split_once("url(")?.1.split(')').next()?;
    let (_, data) = source
        .trim()
        .trim_matches(['"', '\''])
        .split_once("base64,")?;
    let data = base64::engine::general_purpose::STANDARD
        .decode(data)
        .ok()?;
    let data = if data.starts_with(b"wOF2") {
        wuff::decompress_woff2(&data).ok()?
    } else {
        data
    };
    for id in fonts.load_font_source(Source::Binary(Arc::new(data))) {
        let mut face = fonts.face(id)?.clone();
        face.families = vec![(family.to_owned(), Language::English_UnitedStates)];
        fonts.remove_face(id);
        fonts.push_face_info(face);
    }
    Some(())
}
