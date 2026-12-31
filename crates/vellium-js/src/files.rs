// SPDX-License-Identifier: MIT
//! The files of the user as scripts hold them. A script has an opaque handle
//! for each and no path, so it can only read what the user gave to its page.

use std::{collections::HashMap, sync::Arc};

use v8::{Array, Local, Object, PinScope, Value};
use vellium_types::file::{BlobData, BlobPart, DiskFile};

use crate::network::bytes;

/// The files that handles of this isolate stand for.
struct Handles {
    template: v8::Global<v8::ObjectTemplate>,
    next: u32,
    files: HashMap<u32, (Arc<DiskFile>, v8::Weak<Object>)>,
}

/// A handle for a file, which is forgotten when scripts drop the handle.
pub(crate) fn handle<'s>(
    scope: &mut PinScope<'s, '_>,
    file: Arc<DiskFile>,
) -> Option<Local<'s, Object>> {
    if scope.get_slot::<Handles>().is_none() {
        let template = v8::ObjectTemplate::new(scope);
        template.set_internal_field_count(1);
        let template = v8::Global::new(scope, template);
        scope.set_slot(Handles {
            template,
            next: 0,
            files: HashMap::new(),
        });
    }
    let handles = scope.get_slot_mut::<Handles>()?;
    let id = handles.next;
    handles.next = id.checked_add(1)?;
    let template = handles.template.clone();
    let object = Local::new(scope, &template).new_instance(scope)?;
    let number = v8::Integer::new_from_unsigned(scope, id);
    object.set_internal_field(0, number.into());
    let forget = Box::new(move |isolate: &mut v8::Isolate| {
        if let Some(handles) = isolate.get_slot_mut::<Handles>() {
            handles.files.remove(&id);
        }
    });
    let weak = v8::Weak::with_finalizer(scope, object, forget);
    let handles = scope.get_slot_mut::<Handles>()?;
    handles.files.insert(id, (file, weak));
    Some(object)
}

pub(crate) fn file(
    scope: &mut PinScope<'_, '_>,
    handle: Local<'_, Value>,
) -> Option<Arc<DiskFile>> {
    let handle = Local::<Object>::try_from(handle).ok()?;
    let id = Local::<Value>::try_from(handle.get_internal_field(scope, 0)?).ok()?;
    let id = crate::bindings::unsigned(id)?;
    let (file, object) = scope.get_slot::<Handles>()?.files.get(&id)?;
    // Another kind of host object may have a number in its first field.
    (*object == handle).then(|| file.clone())
}

/// What scripts get for a file: its name, type, time, size, handle, whether
/// it is a folder, and its path from the folder that the user chose.
pub(crate) fn value<'s>(
    scope: &mut PinScope<'s, '_>,
    file: Arc<DiskFile>,
    path: &str,
) -> Option<Local<'s, Value>> {
    let name = v8::String::new(scope, &file.name())?;
    let mime = v8::String::new(scope, file.mime())?;
    let modified = v8::Number::new(scope, file.last_modified_ms());
    let size = v8::Number::new(scope, file.size() as f64);
    let folder = v8::Boolean::new(scope, file.is_folder());
    let path = v8::String::new(scope, path)?;
    let handle = handle(scope, file)?;
    let fields = [
        name.into(),
        mime.into(),
        modified.into(),
        size.into(),
        handle.into(),
        folder.into(),
        path.into(),
    ];
    Some(Array::new_with_elements(scope, &fields).into())
}

/// Reads the contents of a `Blob`: a `Uint8Array`, or an array of those and of
/// `[handle, start, end]` for ranges of files.
pub(crate) fn blob_data(scope: &mut PinScope<'_, '_>, data: Local<'_, Value>) -> Option<BlobData> {
    if let Some(bytes) = bytes(data) {
        return Some(bytes.into());
    }
    let parts = Local::<Array>::try_from(data).ok()?;
    (0..parts.length())
        .map(|index| {
            let part = parts.get_index(scope, index)?;
            if let Some(bytes) = bytes(part) {
                return Some(BlobPart::Bytes(bytes.into()));
            }
            let range = Local::<Array>::try_from(part).ok()?;
            let handle = range.get_index(scope, 0)?;
            let file = file(scope, handle)?;
            let end = |index| {
                let value = range.get_index(scope, index)?.number_value(scope)?;
                (value >= 0.0 && value <= file.size() as f64).then_some(value as u64)
            };
            let (start, end) = (end(1)?, end(2)?);
            Some(BlobPart::File { file, start, end })
        })
        .collect::<Option<_>>()
        .map(BlobData)
}

/// The array that [`blob_data`] reads.
pub(crate) fn range<'s>(
    scope: &mut PinScope<'s, '_>,
    file: Arc<DiskFile>,
    start: f64,
    end: f64,
) -> Option<Local<'s, Value>> {
    let handle = handle(scope, file)?;
    let start = v8::Number::new(scope, start);
    let end = v8::Number::new(scope, end);
    Some(Array::new_with_elements(scope, &[handle.into(), start.into(), end.into()]).into())
}
