// SPDX-License-Identifier: MIT
//! The messages that wait for the document thread. A script can ask in the
//! middle of a task whether input is among them.

use super::{DocumentTask, MAX_TASKS, Receiver, schedule::is_input};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::Weak,
};
use vellium_types::host::{Input, PointerKind};

pub(super) struct Inbox {
    receiver: Receiver<DocumentTask>,
    /// What a script found by asking. The next turn takes these first.
    early: RefCell<VecDeque<DocumentTask>>,
    /// Input that this turn took and has not delivered.
    taken: Cell<Pending>,
}

#[derive(Clone, Copy, Default)]
struct Pending {
    discrete: bool,
    continuous: bool,
}

impl Pending {
    fn among<'a>(messages: impl IntoIterator<Item = &'a DocumentTask>) -> Self {
        let mut pending = Self::default();
        for message in messages {
            if is_continuous(message) {
                pending.continuous = true;
            } else if is_input(message) {
                pending.discrete = true;
            }
        }
        pending
    }
}

fn is_continuous(message: &DocumentTask) -> bool {
    matches!(message, DocumentTask::Input { task, .. }
        if matches!(task.input, Input::Wheel { .. } | Input::Pointer { kind: PointerKind::Move, .. }))
}

impl Inbox {
    pub fn new(receiver: Receiver<DocumentTask>) -> Self {
        Self {
            receiver,
            early: RefCell::default(),
            taken: Cell::default(),
        }
    }

    pub fn receiver(&self) -> &Receiver<DocumentTask> {
        &self.receiver
    }

    pub fn pop_early(&self) -> Option<DocumentTask> {
        self.early.borrow_mut().pop_front()
    }

    /// Moves at most `count` messages that have come to the end of `messages`.
    pub fn take(&self, count: usize, messages: &mut VecDeque<DocumentTask>) {
        let mut early = self.early.borrow_mut();
        let found = early.len().min(count);
        messages.extend(early.drain(..found));
        messages.extend(self.receiver.try_iter().take(count - found));
    }

    /// Notes the input that the turn has still to deliver, with a move that
    /// waits for the frame.
    pub fn note(&self, left: &VecDeque<DocumentTask>, moved: bool) {
        let mut taken = Pending::among(left);
        taken.continuous |= moved;
        self.taken.set(taken);
    }

    fn is_input_pending(&self, continuous: bool) -> bool {
        let mut early = self.early.borrow_mut();
        let room = MAX_TASKS.saturating_sub(early.len());
        early.extend(self.receiver.try_iter().take(room));
        [self.taken.get(), Pending::among(&*early)]
            .iter()
            .any(|pending| pending.discrete || continuous && pending.continuous)
    }
}

/// `inputPending(continuous)`: whether input waits, with moves and wheel turns or without.
pub(crate) fn input_pending(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut result: v8::ReturnValue<'_>,
) {
    let inbox = scope.get_slot::<Weak<Inbox>>().and_then(Weak::upgrade);
    let continuous = args.get(0).is_true();
    result.set_bool(inbox.is_some_and(|inbox| inbox.is_input_pending(continuous)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc::channel, time::Instant};
    use vellium_types::{
        DocumentId, NodeId, Point,
        host::{DeltaMode, InputTask, KeyKind, Modifiers},
    };

    fn input(input: Input) -> DocumentTask {
        DocumentTask::Input {
            task: InputTask {
                document: DocumentId::ROOT,
                request: 0,
                target: NodeId::NONE,
                find_target: false,
                related: NodeId::NONE,
                time: Instant::now(),
                modifiers: Modifiers::default(),
                input,
            },
            coordinates: None,
            reply: None,
        }
    }

    fn wheel() -> DocumentTask {
        input(Input::Wheel {
            css: Point::default(),
            delta: [0.0; 3],
            mode: DeltaMode::Pixel,
            notch: false,
        })
    }

    fn key() -> DocumentTask {
        input(Input::Key {
            kind: KeyKind::Down,
            key: "a".into(),
            code: "KeyA".into(),
            location: 0,
            repeat: false,
            composing: false,
            text: None,
        })
    }

    #[test]
    fn asking_for_input_keeps_every_message_in_its_place() {
        let (send, receiver) = channel();
        let inbox = Inbox::new(receiver);
        assert!(!inbox.is_input_pending(true));
        send.send(DocumentTask::Menu("0".into())).unwrap();
        assert!(!inbox.is_input_pending(true));
        send.send(wheel()).unwrap();
        assert!(inbox.is_input_pending(true) && !inbox.is_input_pending(false));
        send.send(key()).unwrap();
        assert!(inbox.is_input_pending(false));
        for id in 1..MAX_TASKS * 2 {
            send.send(DocumentTask::Menu(id.to_string())).unwrap();
            inbox.is_input_pending(false);
        }
        let mut messages = VecDeque::from([inbox.pop_early().unwrap()]);
        assert!(inbox.is_input_pending(false));
        inbox.take(1, &mut messages);
        inbox.take(1, &mut messages);
        assert!(!inbox.is_input_pending(true));
        inbox.note(&messages, false);
        assert!(inbox.is_input_pending(false));
        inbox.note(&VecDeque::new(), true);
        assert!(inbox.is_input_pending(true) && !inbox.is_input_pending(false));
        inbox.take(usize::MAX, &mut messages);
        let order: Vec<_> = messages
            .iter()
            .map(|message| match message {
                DocumentTask::Menu(id) => id.parse().unwrap(),
                _ => usize::MAX,
            })
            .collect();
        let expected: Vec<_> = [0, usize::MAX, usize::MAX]
            .into_iter()
            .chain(1..MAX_TASKS * 2)
            .collect();
        assert_eq!(order, expected);
    }
}
