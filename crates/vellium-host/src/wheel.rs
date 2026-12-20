// SPDX-License-Identifier: MIT

use std::{
    collections::VecDeque,
    sync::{Arc, mpsc},
    time::Instant,
};

use vellium_compositor::ScrollOffsets;
use vellium_js::document::{DocumentError, DocumentTask, InputResult};
use vellium_paint::{HitSnapshot, hit_test};
use vellium_types::{
    DocumentNode,
    host::{DeltaMode, Input, InputTask, ListenerFlags},
};

use crate::{HostError, failure};

pub(crate) struct InputQueue {
    scroll: Arc<ScrollOffsets>,
    wheels: VecDeque<Wheel>,
}

struct Wheel {
    snapshot: Arc<HitSnapshot>,
    chain: Box<[DocumentNode]>,
    delta: [f64; 2],
    mode: DeltaMode,
    notch: bool,
    request: u32,
    decision: Option<mpsc::Receiver<Result<InputResult, DocumentError>>>,
}

impl InputQueue {
    pub fn new(scroll: Arc<ScrollOffsets>) -> Self {
        Self {
            scroll,
            wheels: VecDeque::new(),
        }
    }

    pub fn dispatch(
        &mut self,
        tasks: &mpsc::Sender<DocumentTask>,
        task: InputTask,
        snapshot: Option<Arc<HitSnapshot>>,
        decision: Option<mpsc::Sender<Result<InputResult, DocumentError>>>,
    ) -> Result<(), HostError> {
        // A key that may trigger a menu accelerator waits for the page's
        // decision; wheels make their own below.
        let mut reply = decision;
        let mut wheel = None;
        if let (
            Input::Wheel {
                css,
                delta,
                mode,
                notch,
            },
            Some(snapshot),
        ) = (&task.input, snapshot.as_ref())
            && let Some((chain, listeners)) = hit_test(snapshot, *css)
                .filter(|hit| hit.document == task.document && hit.target == task.target)
                .map(|hit| (hit.scroll_chain, hit.listeners))
                // Where the presented regions show nothing under the wheel, it
                // scrolls the scroller they leave out there.
                .or_else(|| snapshot.gap_scroller(*css).filter(|_| task.find_target))
        {
            let decision = if listeners.bits() & ListenerFlags::NON_PASSIVE_WHEEL.bits() != 0 {
                let (sender, receiver) = mpsc::channel();
                reply = Some(sender);
                Some(receiver)
            } else {
                None
            };
            wheel = Some(Wheel {
                snapshot: Arc::clone(snapshot),
                chain,
                delta: [delta[0], delta[1]],
                mode: *mode,
                notch: *notch,
                request: task.request,
                decision,
            });
        }

        tasks
            .send(DocumentTask::Input {
                task,
                reply,
                coordinates: snapshot
                    .map(|s| s as Arc<dyn vellium_types::render::InputCoordinates>),
            })
            .map_err(|_| failure("DocumentError", "document thread closed"))?;
        if let Some(wheel) = wheel {
            if wheel.decision.is_some() {
                self.wheels.push_back(wheel);
            } else {
                self.scroll(&wheel);
            }
        }
        Ok(())
    }

    fn scroll(&self, wheel: &Wheel) -> bool {
        let glide = wheel.notch.then(Instant::now);
        self.scroll.wheel(
            &wheel.snapshot.scrolls,
            &wheel.chain,
            wheel.delta,
            wheel.mode,
            glide,
        )
    }

    pub fn pending(&self) -> bool {
        !self.wheels.is_empty()
    }

    /// Consume the cancelable wheel decisions in delivery order.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Some(wheel) = self.wheels.front() {
            let canceled = match wheel.decision.as_ref().map(mpsc::Receiver::try_recv) {
                None => false,
                Some(Ok(Ok(decision))) => {
                    decision.request != wheel.request || decision.default_prevented
                }
                Some(Err(mpsc::TryRecvError::Empty)) => break,
                Some(_) => true,
            };
            let wheel = self.wheels.pop_front().unwrap();
            if !canceled {
                changed |= self.scroll(&wheel);
            }
        }
        changed
    }
}
