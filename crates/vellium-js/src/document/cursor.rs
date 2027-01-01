// SPDX-License-Identifier: MIT
//! Tells the window what `cursor: auto` is where the pointer is. The window
//! knows which box it is over, and only the document what text there is in it.

use vellium_types::{
    DocumentId, NodeId, Point,
    fragment::Cursor,
    host::{Input, InputTask, PointerType},
    render::InputCoordinates,
};

use super::{DocumentError, DocumentRunner, with_bridge};

#[derive(Default)]
pub(super) struct AutoCursor {
    sink: Option<Box<dyn Fn(Cursor)>>,
    /// Where the mouse went, until a frame has laid out what is there.
    at: Option<MousePlace>,
    told: Option<Cursor>,
}

struct MousePlace {
    document: DocumentId,
    /// Nothing if the document has to find it.
    target: Option<NodeId>,
    point: Point,
}

impl DocumentRunner<'_> {
    /// `sink` hears what `cursor: auto` is under the mouse each time it changes.
    pub fn set_cursor_sink(&mut self, sink: impl Fn(Cursor) + 'static) {
        self.cursor.sink = Some(Box::new(sink));
    }

    pub(super) fn mouse_went(
        &mut self,
        task: &InputTask,
        coordinates: Option<&dyn InputCoordinates>,
    ) -> Result<(), DocumentError> {
        let Input::Pointer {
            device: PointerType::Mouse,
            css,
            scrollbar,
            boundary_update,
            ..
        } = task.input
        else {
            return Ok(());
        };
        if self.cursor.sink.is_none() {
            return Ok(());
        }
        let point = match coordinates {
            Some(view) => view.document_point(task.document, css),
            None => Some(css),
        };
        self.cursor.at = Some(MousePlace {
            document: task.document,
            target: match point {
                Some(_) if !scrollbar && task.find_target => None,
                Some(_) if !scrollbar => Some(task.target),
                _ => Some(NodeId::NONE),
            },
            point: point.unwrap_or_default(),
        });
        // A move comes right before a frame, and this right after one.
        if boundary_update {
            self.tell_cursor()?;
        }
        Ok(())
    }

    pub(super) fn tell_cursor(&mut self) -> Result<(), DocumentError> {
        let Some(place) = self.cursor.at.take() else {
            return Ok(());
        };
        let realm = std::iter::once(&mut self.realm)
            .chain(&mut self.children)
            .find(|realm| realm.document_id == place.document);
        let cursor = match realm {
            Some(realm) => self.isolate.enter(realm, |scope, _| {
                with_bridge(scope, |bridge| {
                    bridge.auto_cursor(place.target, place.point)
                })
            })?,
            // The menu of the window has no text to select.
            None => Cursor::Default,
        };
        if self.cursor.told.replace(cursor) != Some(cursor)
            && let Some(sink) = &self.cursor.sink
        {
            sink(cursor);
        }
        Ok(())
    }
}
