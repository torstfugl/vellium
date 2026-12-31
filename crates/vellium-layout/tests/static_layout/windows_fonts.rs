// SPDX-License-Identifier: MIT
//! The fonts of Windows, with the numbers that Chromium 159 gives. A font that is not
//! installed is left out.
use vellium_layout::StaticDocument;
use vellium_types::{
    engine::{Direction, DocumentEngine, MeasureText},
    render::resource_channel,
};

use super::{BODY, Fixture, inline_tests::build, pages::measure_element, query_tests::input};

fn file(name: &str) -> Option<Vec<u8>> {
    let windows = std::env::var_os("WINDIR")?;
    let fonts = std::path::Path::new(&windows).join("Fonts");
    std::fs::read(fonts.join(name)).ok()
}

/// The width and height of the text, and the height of its line.
fn sizes(css: &str, style: &str, text: &str, assets: &[(&str, u16, &[u8])]) -> [f32; 3] {
    let mut fixture = Fixture::new(css);
    build(
        &mut fixture,
        &format!(
            r#"<div style="position: absolute; white-space: pre; font-size: 100px; {style}"><span>{text}</span></div>"#
        ),
    );
    let pack = fixture.pack_with_assets(assets);
    let (send, _updates) = resource_channel();
    let url = "https://app.test/index.html".parse().unwrap();
    let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
    engine.update_layout(&input()).unwrap();
    let (line, _) = measure_element(&mut engine, BODY + 1);
    let (span, _) = measure_element(&mut engine, BODY + 2);
    [span[2], span[3], line[3]]
}

#[test]
fn installed_fonts_have_the_lines_of_directwrite() {
    for (name, family, width, lines) in [
        ("consola.ttf", "Consolas", 165.0, [117.0, 117.0]),
        ("calibri.ttf", "Calibri", 152.7, [122.0, 122.0]),
        ("pala.ttf", "Palatino Linotype", 190.4, [135.0, 135.0]),
        ("Inkfree.ttf", "Ink Free", 161.4, [124.0, 124.0]),
        ("Gabriola.ttf", "Gabriola", 130.0, [100.0, 170.0]),
        ("arial.ttf", "Arial", 177.8, [112.0, 115.0]),
    ] {
        let Some(bytes) = file(name) else {
            continue;
        };
        // A web font has them from the same tables.
        let css = "@font-face { font-family: Web; src: url(/web.ttf) }";
        for style in [family, "Web"] {
            let style = format!("font-family: '{style}'");
            let [span, content, line] = sizes(css, &style, "xgH", &[("/web.ttf", 5, &bytes)]);
            assert!((span - width).abs() < 0.15, "{family}: {span}");
            assert_eq!([content, line], lines, "{family}");
        }
    }
}

#[test]
fn canvas_text_has_the_lines_of_installed_fonts() {
    if file("consola.ttf").is_none() {
        return;
    }
    let pack = Fixture::new("").pack();
    let (send, _updates) = resource_channel();
    let url = "https://app.test/index.html".parse().unwrap();
    let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
    let text: Vec<_> = "xgH".encode_utf16().collect();
    let metrics = engine
        .measure_text(MeasureText {
            font_environment: None,
            font_css: "100px Consolas",
            text: &text,
            direction: Direction::Ltr,
            letter_spacing: "",
            word_spacing: 0.0,
        })
        .unwrap();
    assert_eq!([metrics.font_ascent, metrics.font_descent], [92.0, 25.0]);
}
