// SPDX-License-Identifier: MIT

use std::{collections::BTreeMap, sync::Mutex, time::Instant};

use vellium_paint::{PropertyTrees, ScrollAhead, ScrollNode, Wait};
use vellium_types::{
    DocumentNode, Point, ScrollOffset, fragment::OverscrollBehavior, host::DeltaMode,
};

use crate::glide::Glide;

/// How long after its last frame a node counts as moving.
const MOTION: std::time::Duration = std::time::Duration::from_millis(50);

/// Moves of a scrollbar's thumb this close together make one drag: a little
/// over two frames at 60Hz.
const DRAG: std::time::Duration = std::time::Duration::from_millis(34);

/// How long a view waits for a document that draws nothing new. After that
/// the drag shows whatever is there, so that a busy page still scrolls.
const PATIENCE: std::time::Duration = std::time::Duration::from_millis(500);

/// A view whose scrollbar's thumb was dragged and that has not got there.
#[derive(Clone, Copy, Debug, Default)]
struct Waiting {
    /// The document's offset in the last frame it drew.
    generation: Option<u64>,
    /// The first frame time since that frame.
    since: Option<Instant>,
    given_up: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Offset {
    point: Point,
    generation: u64,
}

impl From<&ScrollNode> for Offset {
    fn from(node: &ScrollNode) -> Self {
        Self {
            point: node.initial_offset,
            generation: node.generation,
        }
    }
}

#[derive(Debug, Default)]
struct State {
    current: BTreeMap<DocumentNode, Offset>,
    presented: BTreeMap<DocumentNode, Offset>,
    echo: Vec<ScrollOffset>,
    /// The offsets the document was told before their frame, see `announce`.
    announced: BTreeMap<DocumentNode, Offset>,
    glides: BTreeMap<DocumentNode, Glide>,
    /// The frame time the running glides were last moved to.
    advanced: Option<Instant>,
    /// The document's own scrolling already applied, see `ScrollFrame::moved`.
    moved: BTreeMap<DocumentNode, Point>,
    /// Each node's offset at the last frame time, how far it moved in that
    /// frame, and the time.
    motion: BTreeMap<DocumentNode, (Point, Point, Instant)>,
    /// When each node last moved by a jump of its scrollbar's thumb, and the
    /// nodes that jumped since the last frame time.
    jumped: BTreeMap<DocumentNode, Instant>,
    jumps: std::collections::BTreeSet<DocumentNode>,
    waiting: BTreeMap<DocumentNode, Waiting>,
    /// The offset sent again for a view at rest that its display list did
    /// not cover, see `presented`.
    asked: BTreeMap<DocumentNode, Offset>,
}

impl State {
    fn waits(&self, owner: DocumentNode) -> bool {
        self.waiting
            .get(&owner)
            .is_some_and(|waiting| !waiting.given_up)
    }

    fn offset(&self, node: &ScrollNode) -> Offset {
        self.current
            .get(&node.owner)
            .copied()
            .filter(|offset| offset.generation >= node.generation)
            .unwrap_or_else(|| Offset::from(node))
    }

    /// The document scrolls from the last offset it was sent, which is older
    /// than what is on screen while the user scrolls. Its scrolls therefore
    /// apply as distances, so a page that corrects its position after a change
    /// of height doesn't undo the user's scroll or lose its correction. A
    /// running glide still goes the rest of its way, as in Chromium, and stays
    /// on whole device pixels at `scale`.
    fn follow_document(&mut self, node: &ScrollNode, scale: f32) {
        let moved = node.moved;
        let Some(seen) = self.moved.insert(node.owner, moved) else {
            return;
        };
        let by = Point {
            x: moved.x - seen.x,
            y: moved.y - seen.y,
        };
        if by == Point::default() {
            return;
        }
        let glide = self.glides.get_mut(&node.owner);
        let gliding = glide.is_some();
        if let Some(glide) = glide {
            glide.shift(by);
        }
        // Several scrolls in one commit can take the document's generation past
        // that of a glide it hasn't seen.
        if let Some(offset) = self.current.get_mut(&node.owner)
            && (gliding || offset.generation >= node.generation)
        {
            let to = |at: f32, by: f32| {
                if gliding {
                    ((at + by) * scale).round() / scale
                } else {
                    at + by
                }
            };
            offset.point = Point {
                x: to(offset.point.x, by.x),
                y: to(offset.point.y, by.y),
            };
            offset.generation = offset.generation.max(node.generation).saturating_add(1);
        }
    }
}

/// Wheel updates are staged until the render latch. Only presented offsets are
/// visible to document hit testing or sent back through ScrollSync.
#[derive(Debug, Default)]
pub struct ScrollOffsets(Mutex<State>);

impl ScrollOffsets {
    /// `glide` is the time of a mouse wheel notch, which moves over several
    /// frames. Other deltas already arrive once per frame and apply at once.
    pub fn wheel(
        &self,
        scrolls: &[ScrollNode],
        chain: &[DocumentNode],
        delta: [f64; 2],
        mode: DeltaMode,
        glide: Option<Instant>,
    ) -> bool {
        let mut state = self.0.lock().unwrap();
        let mut changed = false;
        let mut remainder = delta;
        for &owner in chain {
            let Some(node) = scrolls.iter().skip(1).find(|node| node.owner == owner) else {
                continue;
            };
            let saved = state.offset(node);
            let here = node.clamp(saved.point);
            let running = state.glides.get(&owner).copied();
            let before = match running {
                Some(running) if glide.is_some() => node.clamp(running.to),
                _ => here,
            };
            let after = wheel_node(node, before, &mut remainder, mode);
            if before != after && saved.generation != u64::MAX {
                changed = true;
                state.waiting.remove(&owner);
                if let Some(now) = glide {
                    // A running glide stands where the last frame left it. Starting
                    // later would lose the time in between.
                    let start = running.and(state.advanced).unwrap_or(now);
                    let next = Glide::new(here, after, running.as_ref(), start);
                    state.glides.insert(owner, next);
                } else {
                    state.glides.remove(&owner);
                    state.current.insert(
                        owner,
                        Offset {
                            point: after,
                            generation: saved.generation + 1,
                        },
                    );
                }
            }
            if remainder == [0.0; 2] {
                break;
            }
        }
        changed
    }

    /// Moves the running glides to where they are at `now`, in steps of whole
    /// pixels at `scale`. Returns whether any needs another frame.
    pub(crate) fn advance(&self, now: Instant, scale: f32) -> bool {
        let mut state = self.0.lock().unwrap();
        let State {
            current,
            glides,
            advanced,
            motion,
            presented,
            jumped,
            jumps,
            waiting,
            ..
        } = &mut *state;
        for waiting in waiting.values_mut() {
            let since = *waiting.since.get_or_insert(now);
            waiting.given_up |= now.saturating_duration_since(since) > PATIENCE;
        }
        let waits = waiting.values().any(|waiting| !waiting.given_up);
        glides.retain(|owner, glide| {
            let offset = current.entry(*owner).or_default();
            let point = glide.at(now, scale);
            if point != offset.point {
                *offset = Offset {
                    point,
                    generation: offset.generation.saturating_add(1),
                };
            }
            !glide.finished(now)
        });
        for (&owner, offset) in current.iter() {
            // A node seen moving for the first time moved from where it was
            // shown.
            let from = presented
                .get(&owner)
                .map_or(offset.point, |shown| shown.point);
            let (at, step, when) = motion.entry(owner).or_insert((from, Point::default(), now));
            let by = Point {
                x: offset.point.x - at.x,
                y: offset.point.y - at.y,
            };
            // A frame may move the nodes once more before it is drawn.
            *step = if *when == now {
                Point {
                    x: step.x + by.x,
                    y: step.y + by.y,
                }
            } else {
                by
            };
            // A lone jump of the thumb is not motion, but the moves of a drag
            // that follow each other are.
            if jumps.remove(&owner) {
                let dragging = jumped
                    .insert(owner, now)
                    .is_some_and(|last| now.saturating_duration_since(last) <= DRAG);
                if !dragging {
                    *step = Point::default();
                }
            }
            *at = offset.point;
            *when = now;
        }
        *advanced = (!glides.is_empty()).then_some(now);
        advanced.is_some() || waits
    }

    /// Stage an absolute drag or relative step against the newest generation.
    /// Preserve pending input on the other axis until the shared presentation echo.
    pub fn scrollbar(
        &self,
        node: &ScrollNode,
        axis: vellium_paint::ScrollAxis,
        value: f32,
        relative: bool,
    ) -> bool {
        let mut state = self.0.lock().unwrap();
        let saved = state.offset(node);
        let mut point = node.clamp(saved.point);
        let position = match axis {
            vellium_paint::ScrollAxis::Horizontal => &mut point.x,
            vellium_paint::ScrollAxis::Vertical => &mut point.y,
        };
        let [min, max] = node.offset_limits()[axis as usize];
        let next = (if relative { *position + value } else { value }).clamp(min, max);
        if !node.axes[axis as usize]
            || !next.is_finite()
            || next == *position
            || saved.generation == u64::MAX
        {
            return false;
        }
        *position = next;
        state.glides.remove(&node.owner);
        if !relative {
            state.jumps.insert(node.owner);
            state.waiting.entry(node.owner).or_default();
        }
        state.current.insert(
            node.owner,
            Offset {
                point,
                generation: saved.generation + 1,
            },
        );
        true
    }

    /// The offset the compositor shows `node` at next, which input that
    /// steps from where the view is starts from.
    pub fn offset(&self, node: &ScrollNode) -> Point {
        node.clamp(self.0.lock().unwrap().offset(node).point)
    }

    /// Where the compositor has scrolled ahead of the document, for a build
    /// at `now` to cull around.
    pub(crate) fn ahead(&self, now: Instant) -> BTreeMap<DocumentNode, ScrollAhead> {
        let state = self.0.lock().unwrap();
        // A frame time that stopped coming means the node stopped.
        let step = |owner: &DocumentNode| {
            state
                .motion
                .get(owner)
                .filter(|(_, _, when)| now.saturating_duration_since(*when) <= MOTION)
                .map_or(Point::default(), |&(_, step, _)| step)
        };
        let mut ahead: BTreeMap<_, _> = state
            .current
            .iter()
            .map(|(&owner, offset)| {
                let to = state
                    .glides
                    .get(&owner)
                    .map_or(offset.point, |glide| glide.to);
                (
                    owner,
                    ScrollAhead {
                        generation: offset.generation,
                        now: offset.point,
                        to,
                        moved: state.moved.get(&owner).copied(),
                        step: step(&owner),
                        waits: state.waits(owner),
                    },
                )
            })
            .collect();
        // Only a node the document left at the origin with generation 0 has a
        // glide but no offset yet, see `latch`.
        for (&owner, glide) in &state.glides {
            ahead.entry(owner).or_insert(ScrollAhead {
                generation: 0,
                now: glide.from,
                to: glide.to,
                moved: state.moved.get(&owner).copied(),
                step: step(&owner),
                waits: false,
            });
        }
        ahead
    }

    /// Takes note of the offsets the document drew the coming frame for.
    pub(crate) fn adopt(&self, scrolls: &[ScrollNode]) {
        let mut state = self.0.lock().unwrap();
        let State { waiting, .. } = &mut *state;
        waiting.retain(|owner, waiting| {
            let Some(node) = scrolls.iter().skip(1).find(|node| node.owner == *owner) else {
                return false;
            };
            if waiting.generation != Some(node.generation) {
                *waiting = Waiting {
                    generation: Some(node.generation),
                    ..Waiting::default()
                };
            }
            true
        });
    }

    pub(crate) fn latch(&self, scrolls: &mut [ScrollNode], scale: f32) -> bool {
        let mut state = self.0.lock().unwrap();
        let mut changed = false;
        for scroll in scrolls.iter_mut().skip(1) {
            let document = Offset::from(&*scroll);
            let shown = (document, scroll.waits);
            let drawn = scroll
                .waits
                .take()
                .map_or(document.point, |wait| wait.drawn);
            state.follow_document(scroll, scale);
            if state.waits(scroll.owner)
                && let Some(&offset) = state.current.get(&scroll.owner)
                && offset.generation >= document.generation
            {
                let target = scroll.clamp(offset.point);
                let near = scroll.near(drawn, target);
                if near != target {
                    scroll.initial_offset = near;
                    scroll.waits = Some(Wait { drawn, target });
                    changed |= shown != (Offset::from(&*scroll), scroll.waits);
                    continue;
                }
            }
            if state.waits(scroll.owner) {
                state.waiting.remove(&scroll.owner);
            }
            if let Some(&offset) = state.current.get(&scroll.owner)
                && offset.generation >= document.generation
            {
                let point = scroll.clamp(offset.point);
                let conflict =
                    offset.generation == document.generation && offset.point != document.point;
                scroll.initial_offset = point;
                // A simultaneous document edit can reuse the user generation.
                // Keep the compositor's offset and echo it under a newer generation.
                scroll.generation = offset
                    .generation
                    .saturating_add(u64::from(conflict || point != offset.point));
            }
            let resolved = Offset::from(&*scroll);
            if resolved != Offset::default() {
                state.current.insert(scroll.owner, resolved);
            }
            changed |= shown != (resolved, None);
        }
        changed
    }

    /// The offsets the coming frame shows that the document has not been told,
    /// for its scroll events to run before that frame rather than after it.
    /// `scrolls` are the nodes of the current frame.
    pub(crate) fn announce(&self, scrolls: &[ScrollNode]) -> Vec<ScrollOffset> {
        let mut state = self.0.lock().unwrap();
        let mut offsets = Vec::new();
        for node in scrolls.iter().skip(1) {
            let Some(&offset) = state.current.get(&node.owner) else {
                continue;
            };
            // The latch gives an offset it has to move a newer generation.
            if offset.generation <= node.generation
                || offset.point != node.clamp(offset.point)
                || state.announced.get(&node.owner) == Some(&offset)
            {
                continue;
            }
            state.announced.insert(node.owner, offset);
            offsets.push(ScrollOffset {
                owner: node.owner,
                offset: offset.point,
                generation: offset.generation,
            });
        }
        offsets
    }

    pub(crate) fn presented_offset(&self, owner: DocumentNode, generation: u64) -> Option<Point> {
        let state = self.0.lock().unwrap();
        state
            .presented
            .get(&owner)
            .filter(|offset| offset.generation >= generation)
            .map(|offset| offset.point)
    }

    /// The presented offsets, for a build of what queries at them can hit.
    pub(crate) fn presented_ahead(&self) -> BTreeMap<DocumentNode, ScrollAhead> {
        let state = self.0.lock().unwrap();
        state
            .presented
            .iter()
            .map(|(&owner, offset)| {
                (
                    owner,
                    ScrollAhead {
                        generation: offset.generation,
                        now: offset.point,
                        to: offset.point,
                        moved: state.moved.get(&owner).copied(),
                        step: Point::default(),
                        waits: false,
                    },
                )
            })
            .collect()
    }

    pub(crate) fn apply_presented(&self, properties: &mut PropertyTrees) {
        let state = self.0.lock().unwrap();
        for scroll in properties.scrolls.iter_mut().skip(1) {
            if let Some(offset) = state.presented.get(&scroll.owner)
                && offset.generation >= scroll.generation
            {
                scroll.initial_offset = scroll.clamp(offset.point);
                scroll.generation = offset.generation;
            }
        }
    }

    pub(crate) fn presented(&self, scrolls: &[ScrollNode]) {
        let mut state = self.0.lock().unwrap();
        let next: BTreeMap<_, _> = scrolls
            .iter()
            .skip(1)
            .map(|node| (node.owner, Offset::from(node)))
            .collect();
        let waiting: BTreeMap<_, _> = scrolls
            .iter()
            .filter(|node| node.waits.is_some())
            .filter_map(|node| Some((node.owner, *state.current.get(&node.owner)?)))
            .collect();
        let changes: Vec<_> = next
            .iter()
            .filter_map(|(&owner, offset)| {
                // The offset a waiting view is held at would take the document
                // back, so it is told where the user goes.
                let offset = *waiting.get(&owner).unwrap_or(offset);
                (state.presented.get(&owner).copied().unwrap_or_default() != offset).then_some(
                    ScrollOffset {
                        owner,
                        offset: offset.point,
                        generation: offset.generation,
                    },
                )
            })
            .collect();
        let echoes: std::collections::BTreeSet<_> =
            changes.iter().map(|change| change.owner).collect();
        let State {
            echo, announced, ..
        } = &mut *state;
        echo.extend(changes.into_iter().filter(|change| {
            announced.get(&change.owner)
                != Some(&Offset {
                    point: change.offset,
                    generation: change.generation,
                })
        }));
        announced.retain(|owner, _| next.contains_key(owner));
        announced.extend(waiting);
        state.presented = next;
        // A view at rest that its display list does not cover asks the
        // document again under a newer generation, so that a build follows.
        for node in scrolls.iter().skip(1) {
            let shown = Offset::from(node);
            let at_rest = !state.glides.contains_key(&node.owner)
                && state
                    .current
                    .get(&node.owner)
                    .is_none_or(|offset| offset.point == shown.point);
            let echoed = echoes.contains(&node.owner)
                || state.echo.iter().any(|echo| echo.owner == node.owner)
                || state.asked.get(&node.owner) == Some(&shown);
            if node.covers_view(node.initial_offset) || !at_rest || echoed {
                continue;
            }
            let again = Offset {
                point: shown.point,
                generation: shown.generation.saturating_add(1),
            };
            state.current.insert(node.owner, again);
            state.presented.insert(node.owner, again);
            state.asked.insert(node.owner, again);
            state.echo.push(ScrollOffset {
                owner: node.owner,
                offset: again.point,
                generation: again.generation,
            });
        }
    }

    pub(crate) fn take_echo(&self) -> Vec<ScrollOffset> {
        std::mem::take(&mut self.0.lock().unwrap().echo)
    }
}

/// Where `remaining` takes the node from `before`. The part it cannot use stays
/// in `remaining` for the next container in the chain.
fn wheel_node(
    node: &ScrollNode,
    before: Point,
    remaining: &mut [f64; 2],
    mode: DeltaMode,
) -> Point {
    let mut after = [before.x, before.y];
    let limit = node.offset_limits();
    let units = match mode {
        DeltaMode::Pixel => [1.0; 2],
        DeltaMode::Line => [40.0; 2],
        DeltaMode::Page => [
            f64::from(node.scrollport.size.width).max(1.0),
            f64::from(node.scrollport.size.height).max(1.0),
        ],
    };
    for axis in 0..2 {
        if !node.axes[axis] || remaining[axis] == 0.0 {
            continue;
        }
        if !node.wheel_axes[axis] {
            if node.overscroll[axis] != OverscrollBehavior::Auto {
                remaining[axis] = 0.0;
            }
            continue;
        }
        let target = f64::from(after[axis]) + remaining[axis] * units[axis];
        let [min, max] = limit[axis].map(f64::from);
        let position = target.clamp(min, max);
        after[axis] = position as f32;
        remaining[axis] = if node.overscroll[axis] == OverscrollBehavior::Auto {
            (target - position) / units[axis]
        } else {
            0.0
        };
    }
    Point {
        x: after[0],
        y: after[1],
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use vellium_paint::{ScrollId, TransformId};
    use vellium_types::Rect;

    use super::*;

    fn scroll_node_for_test(owner: u32, extent: f32) -> ScrollNode {
        ScrollNode {
            parent: ScrollId(0),
            owner: vellium_types::DocumentId::ROOT.node(vellium_types::NodeId::from_raw(owner)),
            space: TransformId(0),
            scrollport: Rect::new(0.0, 0.0, 40.0, 20.0),
            overflow: Rect::new(0.0, 0.0, 40.0, extent),
            initial_offset: Point::default(),
            generation: 0,
            moved: Point::default(),
            axes: [false, true],
            overlay_scrollbars: false,
            scrollbar_interaction: Default::default(),
            wheel_axes: [false, true],
            overscroll: [OverscrollBehavior::Auto; 2],
            covers: None,
            waits: None,
        }
    }

    /// Applies a wheel delta to one node and tells whether it moved.
    fn turn(
        node: &ScrollNode,
        offsets: &mut BTreeMap<DocumentNode, Offset>,
        remaining: &mut [f64; 2],
    ) -> bool {
        let saved = offsets
            .get(&node.owner)
            .copied()
            .unwrap_or_else(|| Offset::from(node));
        let point = wheel_node(node, saved.point, remaining, DeltaMode::Pixel);
        let generation = saved.generation + u64::from(point != saved.point);
        if point != saved.point {
            offsets.insert(node.owner, Offset { point, generation });
        }
        point != saved.point
    }

    /// The document learns where a frame scrolls to before it is shown, and
    /// is not told again after.
    #[test]
    fn an_offset_is_announced_once_and_before_its_frame() {
        let mut nodes = [
            scroll_node_for_test(0, 20.0),
            scroll_node_for_test(2, 5000.0),
        ];
        let owner = nodes[1].owner;
        let offsets = ScrollOffsets::default();
        let start = Instant::now();
        let mut turn = |ms| {
            offsets.wheel(
                &nodes,
                &[owner],
                [0.0, 100.0],
                DeltaMode::Pixel,
                Some(start),
            );
            let now = start + Duration::from_millis(ms);
            offsets.advance(now, 1.0);
            let told = offsets.announce(&nodes);
            assert!(offsets.announce(&nodes).is_empty());
            // The frame moves the glides to its time again.
            let step = offsets.ahead(now)[&owner].step;
            offsets.advance(now, 1.0);
            assert_eq!(offsets.ahead(now)[&owner].step, step);
            offsets.latch(&mut nodes, 1.0);
            offsets.presented(&nodes);
            assert!(offsets.take_echo().is_empty());
            assert_eq!(told[0].offset, nodes[1].initial_offset);
            assert_eq!(told[0].generation, nodes[1].generation);
            told[0].offset.y
        };
        let (first, second) = (turn(16), turn(32));
        assert!(0.0 < first && first < second, "{first} {second}");
        // Input after the announcement is told with the frame.
        offsets.wheel(&nodes, &[owner], [0.0, 30.0], DeltaMode::Pixel, None);
        let told = offsets.announce(&nodes);
        offsets.wheel(&nodes, &[owner], [0.0, 30.0], DeltaMode::Pixel, None);
        offsets.latch(&mut nodes, 1.0);
        offsets.presented(&nodes);
        let echo = offsets.take_echo();
        assert_eq!(echo[0].offset.y, told[0].offset.y + 30.0);
    }

    /// A build learns how far the compositor moved a node in its last
    /// frame, until frames stop coming for it.
    #[test]
    fn ahead_carries_the_last_frames_step_while_frames_come() {
        let mut nodes = [
            scroll_node_for_test(0, 20.0),
            scroll_node_for_test(2, 500.0),
        ];
        let owner = nodes[1].owner;
        let offsets = ScrollOffsets::default();
        let start = Instant::now();
        let frame = Duration::from_millis(16);
        let step = |at| offsets.ahead(at)[&owner].step.y;
        // The first frame that sees the node has nothing to compare with.
        for (index, (delta, moved)) in [(10.0, 0.0), (30.0, 30.0), (0.0, 0.0)]
            .into_iter()
            .enumerate()
        {
            offsets.wheel(&nodes, &[owner], [0.0, delta], DeltaMode::Pixel, None);
            let at = start + frame * index as u32;
            offsets.advance(at, 1.0);
            offsets.latch(&mut nodes, 1.0);
            assert_eq!(step(at), moved, "frame {index}");
        }
        offsets.wheel(&nodes, &[owner], [0.0, 30.0], DeltaMode::Pixel, None);
        offsets.advance(start + frame * 3, 1.0);
        assert_eq!(step(start + frame * 3), 30.0);
        assert_eq!(step(start + frame * 3 + MOTION * 2), 0.0);
        // A jump of the scrollbar's thumb is not motion.
        offsets.latch(&mut nodes, 1.0);
        assert!(offsets.scrollbar(&nodes[1], vellium_paint::ScrollAxis::Vertical, 400.0, false));
        offsets.advance(start + frame * 4, 1.0);
        assert_eq!(step(start + frame * 4), 0.0);
        // The moves of a drag that follow it are.
        offsets.latch(&mut nodes, 1.0);
        assert!(offsets.scrollbar(&nodes[1], vellium_paint::ScrollAxis::Vertical, 440.0, false));
        offsets.advance(start + frame * 5, 1.0);
        assert_eq!(step(start + frame * 5), 40.0);
        // A move after a pause starts again.
        offsets.latch(&mut nodes, 1.0);
        let later = start + frame * 5 + DRAG * 2;
        assert!(offsets.scrollbar(&nodes[1], vellium_paint::ScrollAxis::Vertical, 480.0, false));
        offsets.advance(later, 1.0);
        assert_eq!(step(later), 0.0);
    }

    /// A thumb dragged further than the document has drawn leaves the content
    /// near what it drew last, while the thumb and the document go on.
    #[test]
    fn a_dragged_view_waits_for_its_document() {
        let rest = [
            scroll_node_for_test(0, 20.0),
            scroll_node_for_test(2, 5000.0),
        ];
        let offsets = ScrollOffsets::default();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let drag = |node: &ScrollNode, to| {
            assert!(offsets.scrollbar(node, vellium_paint::ScrollAxis::Vertical, to, false));
        };
        let drawn_for = |told: ScrollOffset| {
            let mut nodes = rest.clone();
            nodes[1].initial_offset = told.offset;
            nodes[1].generation = told.generation;
            offsets.adopt(&nodes);
            nodes
        };
        let show = |nodes: &mut [ScrollNode; 2]| {
            offsets.latch(nodes, 1.0);
            offsets.presented(nodes);
            assert!(offsets.take_echo().is_empty());
            (nodes[1].initial_offset.y, nodes[1].bar_offset().y)
        };

        let mut nodes = rest.clone();
        drag(&nodes[1], 1000.0);
        assert!(offsets.advance(at(0), 1.0));
        let first = offsets.announce(&nodes)[0];
        assert_eq!(first.offset.y, 1000.0);
        // Half of the scrollport of 20 is drawn around the old offset.
        assert_eq!(show(&mut nodes), (10.0, 1000.0));
        drag(&nodes[1], 2000.0);
        assert!(offsets.advance(at(16), 1.0));
        let second = offsets.announce(&nodes)[0];
        assert_eq!(second.offset.y, 2000.0);
        assert_eq!(show(&mut nodes), (10.0, 2000.0));

        // A build paints around the offset it draws for, not the thumb's.
        let mut nodes = drawn_for(first);
        let ahead = offsets.ahead(at(16))[&nodes[1].owner];
        assert_eq!(
            nodes[1].travel(Some(&ahead)),
            [Point { x: 0.0, y: 1010.0 }; 2]
        );
        assert_eq!(show(&mut nodes), (1010.0, 2000.0));

        let mut nodes = drawn_for(second);
        assert_eq!(show(&mut nodes), (2000.0, 2000.0));
        assert_eq!(nodes[1].waits, None);
        assert!(!offsets.advance(at(32), 1.0));
    }

    #[test]
    fn a_dragged_view_does_not_wait_for_a_stuck_document() {
        let mut nodes = [
            scroll_node_for_test(0, 20.0),
            scroll_node_for_test(2, 5000.0),
        ];
        let offsets = ScrollOffsets::default();
        let start = Instant::now();
        let vertical = vellium_paint::ScrollAxis::Vertical;
        assert!(offsets.scrollbar(&nodes[1], vertical, 1000.0, false));
        assert!(offsets.advance(start, 1.0));
        offsets.latch(&mut nodes, 1.0);
        assert_eq!(nodes[1].initial_offset.y, 10.0);
        let late = start + PATIENCE + Duration::from_millis(1);
        assert!(!offsets.advance(late, 1.0));
        assert!(offsets.latch(&mut nodes, 1.0));
        assert_eq!(nodes[1].initial_offset.y, 1000.0);
        assert!(offsets.scrollbar(&nodes[1], vertical, 2000.0, false));
        offsets.latch(&mut nodes, 1.0);
        assert_eq!(nodes[1].initial_offset.y, 2000.0);
    }

    #[test]
    fn a_wheel_turn_ends_the_wait() {
        let mut nodes = [
            scroll_node_for_test(0, 20.0),
            scroll_node_for_test(2, 5000.0),
        ];
        let owner = nodes[1].owner;
        let offsets = ScrollOffsets::default();
        let vertical = vellium_paint::ScrollAxis::Vertical;
        assert!(offsets.scrollbar(&nodes[1], vertical, 1000.0, false));
        offsets.latch(&mut nodes, 1.0);
        offsets.wheel(&nodes, &[owner], [0.0, 30.0], DeltaMode::Pixel, None);
        offsets.latch(&mut nodes, 1.0);
        assert_eq!(nodes[1].initial_offset.y, 1030.0);
    }

    #[test]
    fn wheel_clamps_and_chains_the_unused_delta() {
        let inner = scroll_node_for_test(2, 25.0);
        let outer = scroll_node_for_test(3, 60.0);
        let mut offsets = BTreeMap::new();
        let mut delta = [0.0, 20.0];
        assert!(turn(&inner, &mut offsets, &mut delta));
        assert_eq!(offsets[&inner.owner].point.y, 5.0);
        assert_eq!(delta, [0.0, 15.0]);
        assert!(turn(&outer, &mut offsets, &mut delta));
        assert_eq!(offsets[&outer.owner].point.y, 15.0);
        assert_eq!(delta, [0.0, 0.0]);
    }

    #[test]
    fn nested_documents_chain_and_echo_independent_offsets_for_the_same_node() {
        let root = scroll_node_for_test(1, 60.0);
        let mut child = scroll_node_for_test(1, 25.0);
        child.owner = vellium_types::DocumentId(4).node(root.owner.node);
        let mut nodes = [scroll_node_for_test(0, 20.0), root, child];
        let offsets = ScrollOffsets::default();
        let mut delta = [0.0, 20.0];
        {
            let mut state = offsets.0.lock().unwrap();
            for node in nodes[1..].iter().rev() {
                turn(node, &mut state.current, &mut delta);
            }
        }
        assert_eq!(delta, [0.0; 2]);
        assert!(offsets.latch(&mut nodes, 1.0));
        offsets.presented(&nodes);
        let echoes = offsets.take_echo();
        assert_eq!(echoes.len(), 2);
        for (sample, (node, y)) in echoes.iter().zip([(&nodes[1], 15.0), (&nodes[2], 5.0)]) {
            assert_eq!(sample.owner, node.owner);
            assert_eq!(sample.offset.y, y);
            assert_eq!(sample.generation, 1);
        }
    }

    #[test]
    fn contain_stops_chaining_and_hidden_overflow_does_not_wheel_scroll() {
        let mut node = scroll_node_for_test(2, 25.0);
        node.overscroll[1] = OverscrollBehavior::Contain;
        let mut offsets = BTreeMap::new();
        let mut delta = [0.0, 20.0];
        assert!(turn(&node, &mut offsets, &mut delta));
        assert_eq!(delta, [0.0, 0.0]);
        assert_eq!(offsets[&node.owner].point.y, 5.0);
        node.wheel_axes[1] = false;
        let mut delta = [0.0, -10.0];
        assert!(!turn(&node, &mut offsets, &mut delta));
        assert_eq!(delta, [0.0, 0.0]);
        node.overscroll[1] = OverscrollBehavior::Auto;
        let mut delta = [0.0, -10.0];
        assert!(!turn(&node, &mut offsets, &mut delta));
        assert_eq!(delta, [0.0, -10.0]);
        assert_eq!(offsets[&node.owner].point.y, 5.0);
    }

    #[test]
    fn wheel_and_document_scrolls_share_one_generation_per_owner() {
        let scroll = ScrollOffsets::default();
        let mut nodes = [
            scroll_node_for_test(0, 20.0),
            scroll_node_for_test(1, 50.0),
            scroll_node_for_test(2, 60.0),
        ];
        let owner = nodes[1].owner;
        nodes[1].initial_offset.y = 5.0;
        nodes[1].generation = 7;
        assert!(!scroll.latch(&mut nodes, 1.0));
        scroll.presented(&nodes);
        assert_eq!(
            scroll.take_echo(),
            [ScrollOffset {
                owner,
                offset: nodes[1].initial_offset,
                generation: 7,
            }]
        );

        let mut delta = [0.0, 9.0];
        {
            let mut state = scroll.0.lock().unwrap();
            assert!(turn(&nodes[1], &mut state.current, &mut delta));
            assert_eq!(state.current[&owner].generation, 8);
            assert!(!state.current.contains_key(&nodes[2].owner));
        }
        assert!(scroll.latch(&mut nodes, 1.0));
        assert_eq!(nodes[1].initial_offset.y, 14.0);
        scroll.presented(&nodes);
        assert_eq!(scroll.take_echo()[0].generation, 8);

        nodes[1].initial_offset.y = 22.0;
        nodes[1].generation = 9;
        assert!(!scroll.latch(&mut nodes, 1.0));
        assert!(scroll.take_echo().is_empty());
        scroll.presented(&nodes);
        assert_eq!(
            scroll.take_echo(),
            [ScrollOffset {
                owner,
                offset: nodes[1].initial_offset,
                generation: 9,
            }]
        );
        scroll.presented(&nodes);
        assert!(scroll.take_echo().is_empty());
    }

    #[test]
    fn conflicting_document_offset_keeps_user_scroll_with_a_new_generation() {
        let scroll = ScrollOffsets::default();
        let mut nodes = [scroll_node_for_test(0, 20.0), scroll_node_for_test(1, 50.0)];
        let node = &mut nodes[1];
        assert!(turn(
            node,
            &mut scroll.0.lock().unwrap().current,
            &mut [0.0, 9.0]
        ));
        node.initial_offset.y = 12.0;
        node.generation = 1;

        assert!(scroll.latch(&mut nodes, 1.0));
        scroll.presented(&nodes);
        assert_eq!(
            scroll.take_echo(),
            [ScrollOffset {
                owner: nodes[1].owner,
                offset: Point { x: 0.0, y: 9.0 },
                generation: 2,
            }]
        );
    }

    #[test]
    fn a_notch_glides_and_the_next_one_adds_to_where_it_was_going() {
        let mut nodes = [
            scroll_node_for_test(0, 20.0),
            scroll_node_for_test(1, 1000.0),
        ];
        let (scroll, start) = (ScrollOffsets::default(), Instant::now());
        let at = |ms| start + Duration::from_millis(ms);
        let notch = |now| {
            let chain = [nodes[1].owner];
            let delta = [0.0, 100.0];
            scroll.wheel(&nodes, &chain, delta, DeltaMode::Pixel, Some(now))
        };
        assert!(notch(at(0)));
        assert!(notch(at(0)));
        let mut seen = Vec::new();
        for frame in 1..=20 {
            let running = scroll.advance(at(frame * 16), 1.0);
            scroll.latch(&mut nodes, 1.0);
            seen.push(nodes[1].initial_offset.y);
            if !running {
                break;
            }
        }
        assert!(
            seen.is_sorted() && seen[0] > 0.0 && seen.len() > 5,
            "{seen:?}"
        );
        assert_eq!(seen.last(), Some(&200.0));
        assert!(!scroll.advance(at(1000), 1.0));
    }

    #[test]
    fn a_page_correcting_its_position_moves_the_glide_along() {
        let mut nodes = [
            scroll_node_for_test(0, 20.0),
            scroll_node_for_test(1, 1000.0),
        ];
        let (scroll, start) = (ScrollOffsets::default(), Instant::now());
        let at = |ms| start + Duration::from_millis(ms);
        scroll.latch(&mut nodes, 1.0);
        let chain = [nodes[1].owner];
        let turn = [0.0, 100.0];
        scroll.wheel(&nodes, &chain, turn, DeltaMode::Pixel, Some(start));
        assert!(scroll.advance(at(60), 1.0));
        scroll.latch(&mut nodes, 1.0);
        let before = nodes[1].initial_offset.y;

        // The document has seen none of this yet and scrolls 15 px from zero.
        nodes[1].initial_offset.y = 15.0;
        nodes[1].generation = 1;
        nodes[1].moved.y = 15.0;
        scroll.latch(&mut nodes, 1.0);
        assert_eq!(nodes[1].initial_offset.y, before + 15.0);
        scroll.advance(at(500), 1.0);
        scroll.latch(&mut nodes, 1.0);
        assert_eq!(nodes[1].initial_offset.y, 115.0);
    }

    #[test]
    fn a_page_correcting_a_glide_by_part_of_a_pixel_leaves_it_on_whole_ones() {
        let mut nodes = [
            scroll_node_for_test(0, 20.0),
            scroll_node_for_test(1, 1000.0),
        ];
        let (scroll, start) = (ScrollOffsets::default(), Instant::now());
        scroll.latch(&mut nodes, 1.25);
        let chain = [nodes[1].owner];
        let turn = [0.0, 100.0];
        scroll.wheel(&nodes, &chain, turn, DeltaMode::Pixel, Some(start));
        scroll.advance(start + Duration::from_millis(60), 1.25);
        nodes[1].generation = 1;
        nodes[1].moved.y = 15.3;
        scroll.latch(&mut nodes, 1.25);
        let pixels = nodes[1].initial_offset.y * 1.25;
        assert!(
            pixels > 19.0 && (pixels - pixels.round()).abs() < 1e-4,
            "{pixels}"
        );
        scroll.advance(start + Duration::from_millis(500), 1.25);
        scroll.latch(&mut nodes, 1.25);
        assert_eq!(nodes[1].initial_offset.y, 115.3);
    }

    #[test]
    fn several_document_scrolls_in_one_commit_do_not_hide_the_glide() {
        let mut nodes = [
            scroll_node_for_test(0, 20.0),
            scroll_node_for_test(1, 1000.0),
        ];
        let (scroll, start) = (ScrollOffsets::default(), Instant::now());
        scroll.latch(&mut nodes, 1.0);
        let chain = [nodes[1].owner];
        let turn = [0.0, 100.0];
        scroll.wheel(&nodes, &chain, turn, DeltaMode::Pixel, Some(start));
        scroll.advance(start + Duration::from_millis(60), 1.0);
        scroll.latch(&mut nodes, 1.0);
        let before = nodes[1].initial_offset.y;
        nodes[1].initial_offset.y = 700.0;
        nodes[1].generation = 9;
        nodes[1].moved.y = 700.0;
        scroll.latch(&mut nodes, 1.0);
        assert_eq!(nodes[1].initial_offset.y, before + 700.0);
        scroll.advance(start + Duration::from_millis(500), 1.0);
        scroll.latch(&mut nodes, 1.0);
        assert_eq!(nodes[1].initial_offset.y, 800.0);
    }

    #[test]
    fn two_notches_after_a_pause_still_glide() {
        let mut nodes = [
            scroll_node_for_test(0, 20.0),
            scroll_node_for_test(1, 1000.0),
        ];
        let (scroll, start) = (ScrollOffsets::default(), Instant::now());
        scroll.advance(start, 1.0);
        let chain = [nodes[1].owner];
        let now = start + Duration::from_secs(5);
        for _ in 0..2 {
            scroll.wheel(&nodes, &chain, [0.0, 100.0], DeltaMode::Pixel, Some(now));
        }
        assert!(scroll.advance(now + Duration::from_millis(16), 1.0));
        scroll.latch(&mut nodes, 1.0);
        let y = nodes[1].initial_offset.y;
        assert!(y > 0.0 && y < 100.0, "{y}");
    }

    #[test]
    fn a_notch_between_frames_does_not_hold_up_the_glide() {
        let mut nodes = [
            scroll_node_for_test(0, 20.0),
            scroll_node_for_test(1, 1000.0),
        ];
        let (scroll, start) = (ScrollOffsets::default(), Instant::now());
        let at = |ms| start + Duration::from_millis(ms);
        let mut last = 0.0;
        for frame in 1..8 {
            // The notch comes after the time of the frame being prepared.
            let notch = Some(at(frame * 16 + 12));
            let chain = [nodes[1].owner];
            scroll.wheel(&nodes, &chain, [0.0, 50.0], DeltaMode::Pixel, notch);
            scroll.advance(at(frame * 16), 1.0);
            scroll.latch(&mut nodes, 1.0);
            let y = nodes[1].initial_offset.y;
            assert!(frame == 1 || y > last, "frame {frame}: {last} to {y}");
            last = y;
        }
    }
}
