// SPDX-License-Identifier: MIT
//! Reads SVGs whose filters would take resvg minutes, and those that it cannot
//! take at all.

use std::{borrow::Cow, ops::Range};

use resvg::usvg;

/// The detail of a further octave is fainter than a step of a color.
const MOST_OCTAVES: f32 = 9.0;
/// A turbulence changes this many times in a pixel at most, which is noise long
/// before. resvg counts the changes from the corner in an `i32`.
const MOST_FREQUENCY: f32 = 256.0;
/// The most pixels around each one that a morphology looks at in one go.
const MOST_AROUND: f32 = 256.0;
/// How far a morphology looks at most, which takes long enough on a large image.
const MOST_RADIUS: f32 = 200.0;

/// usvg and resvg panic for a few numbers beyond what an `f32` can be. Then the
/// SVG draws nothing.
pub(crate) fn or_nothing<T>(draw: impl FnOnce() -> Option<T>) -> Option<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(draw)).ok()?
}

pub(crate) fn parse(xml: &str, options: &usvg::Options<'_>) -> Option<usvg::Tree> {
    or_nothing(|| {
        let xml = limit_numbers(xml);
        usvg::Tree::from_str(&limit_filters(&xml), options).ok()
    })
}

/// Brings numbers like `1e30` down to `1e15`. usvg makes millions of curves for
/// a round corner of that size.
fn limit_numbers(xml: &str) -> Cow<'_, str> {
    const MOST_ZEROS: u32 = 15;
    let bytes = xml.as_bytes();
    let digits = |from: usize| {
        let rest = bytes[from..].iter();
        rest.take_while(|byte| byte.is_ascii_digit()).count()
    };
    // There the letters around numbers are commands.
    let paths: Vec<Range<usize>> = (xml.match_indices("d="))
        .filter(|&(at, _)| xml[..at].ends_with(char::is_whitespace))
        .filter_map(|(at, _)| {
            let quote = xml[at + 2..].chars().next()?;
            let end = xml[at + 3..].find(quote)?;
            Some(at..at + 3 + end)
        })
        .collect();
    let mut changes: Vec<Range<usize>> = Vec::new();
    for (at, _) in xml.match_indices(['e', 'E']) {
        let start = at + 1 + usize::from(bytes.get(at + 1) == Some(&b'+'));
        let end = start + digits(start.min(bytes.len()));
        let number = |byte: &u8| byte.is_ascii_digit() || *byte == b'.';
        let first = bytes[..at].iter().rposition(|byte| !number(byte));
        // Colors and names can look like such a number.
        let before = first.map(|first| bytes[first]);
        let in_path = paths.partition_point(|path| path.end < at);
        let in_path = paths.get(in_path).is_some_and(|path| path.start < at);
        let named =
            |byte: u8| !in_path && (byte.is_ascii_alphanumeric() || matches!(byte, b'#' | b'_'));
        let alone = first != at.checked_sub(1)
            && !before.is_some_and(named)
            && !bytes.get(end).is_some_and(|&byte| named(byte));
        let zeros = xml
            .get(start..end)
            .and_then(|zeros| zeros.parse::<u32>().ok());
        if alone && zeros.is_some_and(|zeros| zeros > MOST_ZEROS) {
            changes.push(start..end);
        }
    }
    // The text of an image could have one by chance.
    if changes.is_empty() || xml.contains(";base64,") {
        return Cow::Borrowed(xml);
    }
    let mut limited = xml.to_owned();
    for place in changes.into_iter().rev() {
        limited.replace_range(place, &MOST_ZEROS.to_string());
    }
    Cow::Owned(limited)
}

/// Leaves out octaves that do not show, and has a morphology look first to the
/// sides and then up and down, which finds the same.
pub(crate) fn limit_filters(xml: &str) -> Cow<'_, str> {
    let mut changes: Vec<(Range<usize>, String)> = Vec::new();
    for (start, _) in xml.match_indices("feTurbulence") {
        let tag = &xml[start..start + xml[start..].find('>').unwrap_or(0)];
        if let Some(value) = attribute(tag, "numOctaves")
            && let Ok(octaves) = tag[value.clone()].trim().parse::<f32>()
            && octaves > MOST_OCTAVES
        {
            let place = start + value.start..start + value.end;
            changes.push((place, MOST_OCTAVES.to_string()));
        }
        if let Some(value) = attribute(tag, "baseFrequency")
            && let Some(sides) = numbers(&tag[value.clone()])
            && sides.iter().any(|&side| side > MOST_FREQUENCY)
        {
            let sides = sides
                .iter()
                .map(|side| side.min(MOST_FREQUENCY).to_string());
            let place = start + value.start..start + value.end;
            changes.push((place, sides.collect::<Vec<_>>().join(" ")));
        }
    }
    for (name, _) in xml.match_indices("feMorphology") {
        let Some(start) = xml[..name].rfind('<') else {
            continue;
        };
        let end = name + xml[name..].find('>').unwrap_or(0);
        // The end tag has no radius.
        let tag = &xml[start..end];
        if let Some(split) = split_morphology(tag, changes.len()) {
            changes.push((start..end, split));
        }
    }
    if changes.is_empty() {
        return Cow::Borrowed(xml);
    }
    changes.sort_unstable_by_key(|(place, _)| std::cmp::Reverse(place.start));
    let mut limited = xml.to_owned();
    for (place, by) in changes {
        limited.replace_range(place, &by);
    }
    Cow::Owned(limited)
}

fn split_morphology(tag: &str, number: usize) -> Option<String> {
    let radius = attribute(tag, "radius")?;
    let [x, y] = match numbers(&tag[radius])?[..] {
        [both] => [both, both],
        [x, y] => [x, y],
        _ => return None,
    };
    let [x, y] = [x, y].map(|radius| radius.min(MOST_RADIUS));
    if x * y * 4.0 <= MOST_AROUND || x <= 2.0 || y <= 2.0 {
        return None;
    }
    let with = |values: &[(&str, String)]| {
        let tag = tag.trim_end().trim_end_matches('/').trim_end();
        let mut tag = tag.to_owned();
        for (name, value) in values {
            match attribute(&tag, name) {
                Some(place) => tag.replace_range(place, value),
                None => tag.push_str(&format!(" {name}=\"{value}\"")),
            }
        }
        tag
    };
    // A radius of 0 counts as one of 1 where the other one is not.
    let between = format!("vellium-wide-{number}");
    let first = with(&[
        ("radius", format!("{} 0", x - 1.0)),
        ("result", between.clone()),
    ]);
    let second = with(&[("radius", format!("0 {}", y - 1.0)), ("in", between)]);
    let close = if tag.trim_end().ends_with('/') {
        "/"
    } else {
        ""
    };
    Some(format!("{first}/>{second}{close}"))
}

/// The numbers of an attribute, unless there is something else in it.
fn numbers(value: &str) -> Option<Vec<f32>> {
    value
        .split([' ', ',', '\t', '\n', '\r'])
        .filter(|part| !part.is_empty())
        .map(|part| part.parse().ok())
        .collect()
}

/// Where the value of an attribute is in a tag.
fn attribute(tag: &str, name: &str) -> Option<Range<usize>> {
    let mut at = 0;
    loop {
        let found = at + tag[at..].find(name)?;
        at = found + name.len();
        let own = tag[..found].ends_with([' ', '\t', '\n', '\r']);
        let rest = tag[at..].trim_start();
        let Some(value) = rest.strip_prefix('=').map(str::trim_start) else {
            continue;
        };
        let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''));
        let Some(quote) = quote.filter(|_| own) else {
            continue;
        };
        let start = tag.len() - value.len() + 1;
        let end = start + tag[start..].find(quote)?;
        return Some(start..end);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixels(xml: &str) -> Vec<u8> {
        let tree = usvg::Tree::from_str(xml, &usvg::Options::default()).unwrap();
        let mut image = resvg::tiny_skia::Pixmap::new(60, 40).unwrap();
        resvg::render(&tree, Default::default(), &mut image.as_mut());
        image.take()
    }

    fn svg(filter: &str) -> String {
        format!(
            "<svg xmlns='http://www.w3.org/2000/svg' width='60' height='40'>
            <filter id='f' x='-1' y='-1' width='3' height='3'>{filter}</filter>
            <g filter='url(#f)'><rect x='20' y='10' width='21' height='3' fill='red'/>
            <circle cx='30' cy='20' r='7' fill='#0f08'/></g></svg>"
        )
    }

    #[test]
    fn a_large_morphology_in_two_parts_looks_the_same() {
        for (radius, operator) in [
            ("9", "dilate"),
            ("4 17", "dilate"),
            ("30,3", "dilate"),
            ("9 8", "erode"),
        ] {
            for shape in ["/>", "></feMorphology>"] {
                let own = svg(&format!(
                    "<feOffset dx='1' result='a'/><feMorphology in='SourceGraphic'
                    operator=\"{operator}\" radius=\"{radius}\" result='b'{shape}
                    <feBlend in='b' in2='a'/>"
                ));
                let limited = limit_filters(&own);
                assert_eq!(limited.matches("<feMorphology").count(), 2, "{limited}");
                assert!(pixels(&own) == pixels(&limited), "{radius} {operator}");
            }
        }
    }

    #[test]
    fn usual_filters_stay_as_they_are() {
        let xml =
            svg("<feMorphology radius='2'/><feTurbulence baseFrequency='.02, 3' numOctaves='3'/>");
        assert!(matches!(limit_filters(&xml), Cow::Borrowed(_)));
    }

    #[test]
    fn only_huge_numbers_change() {
        for (own, limited) in [
            (
                "<rect rx='1e38' width=\"-2.5E+30\"/>",
                "<rect rx='1e15' width=\"-2.5E+15\"/>",
            ),
            ("M1e30,1e-30L1e9 9e99z", "M1e30,1e-30L1e9 9e99z"),
            ("M 1e30,1e-30L1e9 9e99 z", "M 1e15,1e-30L1e9 9e15 z"),
            (
                "<path d='M1e+30-1e30L1e9 9e99z'/>",
                "<path d='M1e+15-1e15L1e9 9e15z'/>",
            ),
            ("fill='#1e30' id='b1e30'", "fill='#1e30' id='b1e30'"),
            ("fill='#001e30' x='1e300px'", "fill='#001e30' x='1e300px'"),
            ("1e30 ;base64,", "1e30 ;base64,"),
            ("e30 1e", "e30 1e"),
        ] {
            assert_eq!(limit_numbers(own), limited);
        }
    }

    #[test]
    fn a_filter_with_extreme_values_ends_soon() {
        let xml = svg("<feTurbulence baseFrequency='1e9' numOctaves='100000000'/>
            <feMorphology radius='1e6'/><feGaussianBlur stdDeviation='1e6'/>");
        let limited = limit_filters(&xml);
        assert!(limited.contains("baseFrequency='256' numOctaves='9'"));
        pixels(&limited);
        let options = usvg::Options::default();
        // This would panic in usvg.
        let xml = svg("<feMorphology radius='3e38' /><feOffset dx='3e38'/>")
            .replace("width='60'", "width='6000' viewBox='0 0 1 1'");
        parse(&xml, &options);
    }
}
