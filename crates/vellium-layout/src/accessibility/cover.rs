// SPDX-License-Identifier: MIT
//! The bounds of a long inline box that goes on over blocks. They span all of
//! the blocks, so the edges of its parts stay in a tree, and a change reads
//! only the parts that it moved.
use std::collections::{BTreeSet, HashMap};

use vellium_types::{NodeId, a11y::accesskit as ax, fragment::FragmentId};

use super::place::{NOWHERE, Places, edges_rect, surround};
use crate::query::{Area, Geometry};

/// An inline box with fewer parts is quick to go through.
const MANY: usize = 32;

/// A part of an inline box.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) enum Part {
    /// What it covers on one line.
    Slice(FragmentId),
    /// A block in it, by its element.
    Block(NodeId),
}

pub(super) struct Cover {
    /// The box around the blocks, with where its content starts and how wide
    /// that is, which the areas of the blocks take on.
    pub around: FragmentId,
    across: [f32; 2],
    places: HashMap<Part, usize>,
    free: Vec<usize>,
    blocks: usize,
    /// The edges of the parts in the second half. Before them, each has those
    /// around the two at twice its index, up to the whole at 1.
    edges: Vec<[f32; 4]>,
    /// The parts to read again.
    stale: Vec<Part>,
}

fn part(area: &Area<'_>) -> Part {
    match area.block {
        Some(block) => Part::Block(block),
        None => Part::Slice(area.fragment.id),
    }
}

/// Where the content of a box starts in the document, and how wide it is.
fn across(geometry: &Geometry<'_>, id: FragmentId) -> Option<[f32; 2]> {
    let fragment = geometry.tree.nodes.get(&id)?;
    let [left, width] = Geometry::content_across(fragment);
    Some([geometry.tree.origin(id).x + left, width])
}

impl Cover {
    /// Takes the parts of an inline box, which are steady, if they are many.
    pub fn new(places: &mut Places<'_>, areas: &[Area<'_>]) -> Option<Self> {
        if areas.len() < MANY {
            return None;
        }
        let around = areas.iter().find(|area| area.block.is_some())?.fragment.id;
        let mut cover = Self {
            around,
            across: across(places.geometry, around)?,
            places: HashMap::with_capacity(areas.len()),
            free: Vec::new(),
            blocks: areas.iter().filter(|area| area.block.is_some()).count(),
            edges: vec![NOWHERE; 2 * areas.len().next_power_of_two()],
            stale: Vec::new(),
        };
        let leaves = cover.edges.len() / 2;
        for (index, area) in areas.iter().enumerate() {
            if !cover.holds(area) {
                return None;
            }
            cover.places.insert(part(area), index);
            cover.edges[leaves + index] = places.edges(area);
        }
        cover.free.extend((areas.len()..leaves).rev());
        cover.add_up();
        Some(cover)
    }

    /// Whether an area is that of a slice or of a block in the one box.
    fn holds(&self, area: &Area<'_>) -> bool {
        area.block.is_none() || area.inside && area.fragment.id == self.around
    }

    fn add_up(&mut self) {
        for index in (1..self.edges.len() / 2).rev() {
            self.edges[index] = surround(self.edges[2 * index], self.edges[2 * index + 1]);
        }
    }

    /// Notes that a part changed or came.
    pub fn touch(&mut self, part: Part) {
        self.stale.push(part);
    }

    /// Notes that a part may be gone.
    pub fn touch_known(&mut self, part: Part) {
        if self.places.contains_key(&part) {
            self.touch(part);
        }
    }

    /// Reads the parts that changed again and returns the bounds in `space`.
    /// `None` asks for a look at all parts. The `anonymous` boxes that the
    /// inline box owns are not parts of it.
    pub fn update(
        &mut self,
        places: &mut Places<'_>,
        space: usize,
        owner: NodeId,
        anonymous: &BTreeSet<FragmentId>,
    ) -> Option<ax::Rect> {
        let geometry = places.geometry;
        if across(geometry, self.around) != Some(self.across) || !geometry.is_inline_box(owner) {
            return None;
        }
        for part in std::mem::take(&mut self.stale) {
            let area = match part {
                Part::Slice(id) => geometry
                    .tree
                    .nodes
                    .get(&id)
                    .filter(|fragment| fragment.owner == owner && !anonymous.contains(&id))
                    .map(|fragment| Area::own(fragment, fragment.border_box)),
                Part::Block(block) => geometry.area_in(owner, block),
            };
            let Some(area) = area else {
                if let Some(index) = self.places.remove(&part) {
                    self.set(index, NOWHERE);
                    self.free.push(index);
                    self.blocks -= usize::from(matches!(part, Part::Block(_)));
                }
                continue;
            };
            if !self.holds(&area) || !places.steady(space, area.fragment, area.inside) {
                return None;
            }
            let index = match self.places.get(&part) {
                Some(&index) => index,
                None => self.place(part),
            };
            self.set(index, places.edges(&area));
        }
        // Without any area, the first part alone counts.
        (self.blocks > 0 && self.edges[1] != NOWHERE).then(|| edges_rect(self.edges[1]))
    }

    fn place(&mut self, part: Part) -> usize {
        let index = self.free.pop().unwrap_or_else(|| {
            let leaves = self.edges.len() / 2;
            let mut edges = vec![NOWHERE; 4 * leaves];
            edges[2 * leaves..3 * leaves].copy_from_slice(&self.edges[leaves..]);
            self.edges = edges;
            self.add_up();
            self.free.extend((leaves + 1..2 * leaves).rev());
            leaves
        });
        self.places.insert(part, index);
        self.blocks += usize::from(matches!(part, Part::Block(_)));
        index
    }

    fn set(&mut self, index: usize, edges: [f32; 4]) {
        let mut index = self.edges.len() / 2 + index;
        self.edges[index] = edges;
        while index > 1 {
            index /= 2;
            self.edges[index] = surround(self.edges[2 * index], self.edges[2 * index + 1]);
        }
    }
}
