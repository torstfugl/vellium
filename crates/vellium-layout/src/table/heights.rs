// SPDX-License-Identifier: MIT
//! How the rows of a table get their heights, and how they share what a cell
//! across several rows, a row group or the table has more than they need. The
//! order is Chromium's: rows with a height in percent up to it, rows without a
//! height of their own, empty ones, and then all.
use std::ops::Range;

/// A row, or a group of rows, whose height is not final yet.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Track {
    pub height: f32,
    /// The largest share that it, or a cell in it, wants of what is around.
    pub percent: Option<f32>,
    /// Whether it, or a cell in it, has a height.
    pub sized: bool,
    /// Whether a cell across several rows starts in it.
    pub starts_span: bool,
}

/// The rows that share the height of a row group.
#[derive(Clone, Debug)]
pub(super) struct Group {
    pub rows: Range<usize>,
    pub height: Option<f32>,
    pub percent: Option<f32>,
    pub is_body: bool,
}

fn total(rows: &[Track]) -> f32 {
    rows.iter().map(|row| row.height).sum()
}

fn spaced(rows: &[Track], spacing: f32) -> f32 {
    total(rows) + spacing * rows.len().saturating_sub(1) as f32
}

/// Gives `amount` to some of the rows by their weights, or in equal parts.
fn share(rows: &mut [Track], amount: f32, weight: impl Fn(&Track) -> Option<f32>) {
    let weights: Vec<_> = rows.iter().map(weight).collect();
    let sum: f32 = weights.iter().flatten().sum();
    let count = weights.iter().flatten().count() as f32;
    for (row, weight) in rows.iter_mut().zip(weights) {
        if let Some(weight) = weight {
            row.height += amount * if sum > 0.0 { weight / sum } else { 1.0 / count };
        }
    }
}

/// Grows tracks with a share of `basis` up to it. Returns what is left of
/// `free`.
fn grow_to_percent(tracks: &mut [Track], basis: f32, free: f32) -> f32 {
    let missing = |track: &Track| {
        let height = track.percent? * basis;
        Some((height - track.height).max(0.0))
    };
    let wanted: f32 = tracks.iter().filter_map(missing).sum();
    let given = wanted.min(free);
    if given > 0.0 {
        share(tracks, given, missing);
    }
    free - given
}

/// Grows rows that are lower than `height` together. A percentage counts as no
/// height without a `basis`.
fn grow(rows: &mut [Track], height: f32, for_span: bool, spacing: f32, basis: Option<f32>) {
    let mut free = height - spaced(rows, spacing);
    if free <= 0.0 || rows.is_empty() {
        return;
    }
    if let Some(basis) = basis {
        free = grow_to_percent(rows, basis, free);
        if free <= 0.0 {
            return;
        }
    }
    if for_span && rows[1..].iter().any(|row| row.starts_span) {
        let (_, rows) = rows.split_first_mut().expect("rows");
        return share(rows, free, |row| row.starts_span.then_some(0.0));
    }
    let sized = |row: &Track| row.sized && (row.percent.is_none() || basis.is_some());
    let is_empty = |row: &Track| row.height == 0.0;
    if rows.iter().any(|row| !is_empty(row) && !sized(row)) {
        return share(rows, free, |row| {
            (!is_empty(row) && !sized(row)).then_some(row.height)
        });
    }
    let all_empty = rows.iter().all(is_empty);
    if for_span && all_empty {
        rows.last_mut().expect("rows").height += free;
    } else if !for_span && rows.iter().any(is_empty) {
        let any_open = rows.iter().any(|row| is_empty(row) && !sized(row));
        share(rows, free, |row| {
            (is_empty(row) && !(any_open && sized(row))).then_some(0.0)
        });
    } else {
        share(rows, free, |row| Some(row.height));
    }
}

/// Makes rows high enough for a cell across them.
pub(super) fn hold_cell(rows: &mut [Track], height: f32, spacing: f32) {
    grow(rows, height, true, spacing, None);
}

/// Makes the rows of each group as high as the group says. Later rows get what
/// the shares before them leave of all of the group.
pub(super) fn hold_groups(rows: &mut [Track], groups: &[Group], spacing: f32) {
    for group in groups {
        let rows = &mut rows[group.rows.clone()];
        let mut left = 1.0;
        for percent in rows.iter_mut().filter_map(|row| row.percent.as_mut()) {
            *percent = percent.min(left);
            left -= *percent;
        }
        if let Some(height) = group.height {
            grow(rows, height, false, spacing, Some(height));
        }
    }
}

/// Gives the rows what the table has more than they need. `height` is without
/// the spacing around groups.
pub(super) fn fill(rows: &mut [Track], groups: &[Group], height: f32, spacing: f32) {
    let mut tracks: Vec<_> = groups
        .iter()
        .map(|group| Track {
            height: spaced(&rows[group.rows.clone()], spacing),
            percent: group.percent,
            sized: group.height.is_some(),
            starts_span: false,
        })
        .collect();
    let mut free = height - total(&tracks);
    if free <= 0.0 {
        return;
    }
    free = grow_to_percent(&mut tracks, height, free);
    if free > 0.0 {
        // The rest goes to groups that are not a header or footer, if there are
        // any, first to those without a height, and last to those in percent.
        let any_body = groups.iter().any(|group| group.is_body);
        let rank = |track: &Track| match (track.percent, track.sized) {
            (Some(_), _) => 2,
            (None, sized) => u8::from(sized),
        };
        let open = |group: &Group| group.is_body || !any_body;
        let first = tracks.iter().zip(groups).filter(|(_, group)| open(group));
        let first = first.map(|(track, _)| rank(track)).min();
        let mut chosen: Vec<_> = tracks
            .iter_mut()
            .zip(groups)
            .filter(|(track, group)| open(group) && Some(rank(track)) == first)
            .map(|(track, _)| track)
            .collect();
        let mut grown: Vec<_> = chosen.iter().map(|track| **track).collect();
        share(&mut grown, free, |track| Some(track.height));
        for (track, grown) in chosen.iter_mut().zip(grown) {
            **track = grown;
        }
    }
    for (track, group) in tracks.iter().zip(groups) {
        let rows = &mut rows[group.rows.clone()];
        grow(rows, track.height, false, spacing, Some(track.height));
    }
}
