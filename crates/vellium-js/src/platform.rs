// SPDX-License-Identifier: MIT

use std::{
    sync::mpsc::Sender,
    time::{Duration, Instant},
};

use v8::{Function, FunctionCallbackArguments, Local, Object, PinScope, ReturnValue, Value};
use vellium_types::{
    host::{
        ClipboardItem, FileHandle, HostError, HostRequest, HostValue, UpdateInfo, UpdateProgress,
        UpdaterEvent, UpdaterRequest, UpdaterValue, WindowPlacement,
    },
    native::WindowOp,
};

use crate::{
    bindings::{array, set, string, throw, unsigned},
    context_slots::ContextSlots,
    data,
    network::{bytes, bytes_value},
};

pub(crate) fn install(
    scope: &mut PinScope<'_, '_>,
    host: Local<'_, Object>,
    sender: Option<Sender<HostRequest>>,
    updater: bool,
) -> Option<()> {
    let placement = Function::new(scope, window_placement)?;
    set(scope, host, "windowPlacement", placement.into())?;
    let pending = Function::new(scope, crate::document::input_pending)?;
    set(scope, host, "inputPending", pending.into())?;
    if let Some(sender) = sender {
        scope.set_context_slot(sender);
        for (name, callback) in [
            ("clipboardRead", Function::new(scope, clipboard_read)),
            ("clipboardWrite", Function::new(scope, clipboard_write)),
            ("fileOpen", Function::new(scope, file_open)),
            ("fileSave", Function::new(scope, file_save)),
            ("openExternal", Function::new(scope, open_external)),
            ("fullscreen", Function::new(scope, fullscreen)),
            ("windowOp", Function::new(scope, window_op)),
        ] {
            set(scope, host, name, callback?.into())?;
        }
        // Without these bindings the page's `updater` stays undefined.
        if updater {
            for (name, callback) in [
                ("updaterCheck", Function::new(scope, updater_check)),
                ("updaterDownload", Function::new(scope, updater_download)),
                ("updaterInstall", Function::new(scope, updater_install)),
                ("updaterClose", Function::new(scope, updater_close)),
            ] {
                set(scope, host, name, callback?.into())?;
            }
        }
    }
    Some(())
}

/// The left, top, width and height of the window and of its screen, or nothing
/// in a document without a window.
fn window_placement(
    scope: &mut PinScope<'_, '_>,
    _: v8::FunctionCallbackArguments,
    mut result: v8::ReturnValue,
) {
    if let Some(&WindowPlacement { window, screen }) = scope.get_slot() {
        let sides = [window, screen].concat();
        let sides: Vec<Local<Value>> = sides
            .into_iter()
            .map(|side| v8::Number::new(scope, side).into())
            .collect();
        result.set(v8::Array::new_with_elements(scope, &sides).into());
    }
}

fn send(scope: &mut PinScope<'_, '_>, request: Option<HostRequest>) {
    let Some(request) = request else {
        throw(scope, "invalid host service request", false);
        return;
    };
    if scope
        .context_slot::<Sender<HostRequest>>()
        .is_none_or(|sender| sender.send(request).is_err())
    {
        throw(scope, "host services disconnected", false);
    }
}

fn clipboard_read(
    scope: &mut PinScope<'_, '_>,
    args: FunctionCallbackArguments<'_>,
    _: ReturnValue,
) {
    let id = unsigned(args.get(0));
    send(scope, id.map(|id| HostRequest::ClipboardRead { id }));
    if args.get(1).is_true()
        && let Some(id) = id
    {
        scope.set_context_slot(PendingPaste {
            request: id,
            since: Instant::now(),
        });
    }
}

/// A paste that waits for the clipboard. What the user does after it must not
/// come before the pasted text.
#[derive(Clone, Copy)]
pub(crate) struct PendingPaste {
    pub request: u32,
    since: Instant,
}

impl PendingPaste {
    /// How long another app may take to hand over what it copied.
    const LIMIT: Duration = Duration::from_secs(5);

    pub(crate) fn current(scope: &PinScope<'_, '_>) -> Option<Self> {
        scope.context_slot::<Self>().copied()
    }

    pub(crate) fn left(&self) -> Duration {
        Self::LIMIT.saturating_sub(self.since.elapsed())
    }

    pub(crate) fn finish(scope: &mut PinScope<'_, '_>) {
        scope.remove_context_slot::<Self>();
    }
}

fn clipboard_write(
    scope: &mut PinScope<'_, '_>,
    args: FunctionCallbackArguments<'_>,
    _: ReturnValue,
) {
    let request = (|| {
        let id = unsigned(args.get(0))?;
        let items = Local::<v8::Array>::try_from(args.get(1)).ok()?;
        let items = (0..items.length())
            .map(|index| {
                let entry = Local::<v8::Array>::try_from(items.get_index(scope, index)?).ok()?;
                let mime = entry.get_index(scope, 0)?;
                Some(ClipboardItem {
                    mime: string(scope, mime)?,
                    bytes: bytes(entry.get_index(scope, 1)?)?.into(),
                })
            })
            .collect::<Option<Box<[_]>>>()?;
        Some(HostRequest::ClipboardWrite { id, items })
    })();
    send(scope, request);
}

fn file_open(scope: &mut PinScope<'_, '_>, args: FunctionCallbackArguments<'_>, _: ReturnValue) {
    let request = (|| {
        let id = unsigned(args.get(0))?;
        let accept = Local::<v8::Array>::try_from(args.get(1)).ok()?;
        let multiple = Local::<v8::Boolean>::try_from(args.get(2)).ok()?.is_true();
        let accept = (0..accept.length())
            .map(|index| {
                let entry = accept.get_index(scope, index)?;
                string(scope, entry)
            })
            .collect::<Option<Box<[_]>>>()?;
        Some(HostRequest::FileOpen {
            id,
            accept,
            multiple,
        })
    })();
    send(scope, request);
}

fn file_save(scope: &mut PinScope<'_, '_>, args: FunctionCallbackArguments<'_>, _: ReturnValue) {
    let request = (|| {
        let id = unsigned(args.get(0))?;
        let url = string(scope, args.get(1))?;
        let suggested_name = string(scope, args.get(2))?;
        // Capture the blob before click() returns so revocation cannot race the dialog.
        let data::BlobAsset { mime, bytes } = data::registry(scope).resolve(&url)?;
        Some(HostRequest::FileSave {
            id,
            suggested_name,
            mime,
            bytes,
        })
    })();
    send(scope, request);
}

fn open_external(
    scope: &mut PinScope<'_, '_>,
    args: FunctionCallbackArguments<'_>,
    _: ReturnValue,
) {
    let request = (|| {
        let id = unsigned(args.get(0))?;
        let url = string(scope, args.get(1))?;
        let url = url::Url::parse(&url).ok()?;
        matches!(url.scheme(), "http" | "https" | "mailto" | "tel").then(|| {
            HostRequest::OpenExternal {
                id,
                url: url.into(),
            }
        })
    })();
    send(scope, request);
}

fn fullscreen(scope: &mut PinScope<'_, '_>, args: FunctionCallbackArguments<'_>, _: ReturnValue) {
    let request = unsigned(args.get(0)).and_then(|id| {
        let enter = Local::<v8::Boolean>::try_from(args.get(1)).ok()?.is_true();
        Some(HostRequest::Fullscreen { id, enter })
    });
    send(scope, request);
}

fn window_op(scope: &mut PinScope<'_, '_>, args: FunctionCallbackArguments<'_>, _: ReturnValue) {
    let mut invalid = None;
    let request = (|| {
        let id = unsigned(args.get(0))?;
        let op = string(scope, args.get(1))?;
        let value = args.get(2);
        let op = match op.as_str() {
            "focus" => WindowOp::Focus,
            "title" => WindowOp::SetTitle(string(scope, value)?),
            "zoom" => {
                let factor = value.number_value(scope)?;
                (factor.is_finite() && factor > 0.0).then_some(WindowOp::SetZoom(factor))?
            }
            "close" => WindowOp::Close,
            "relaunch" => WindowOp::Relaunch,
            "exit" => WindowOp::Exit(value.int32_value(scope).unwrap_or(0)),
            "menu" => match crate::menu::parse_menu(&string(scope, value)?) {
                Ok(menu) => WindowOp::SetMenu(menu),
                Err(message) => {
                    invalid = Some(format!("invalid menu: {message}"));
                    return None;
                }
            },
            _ => return None,
        };
        Some(HostRequest::Window { id, op })
    })();
    if let Some(message) = invalid {
        throw(scope, &message, false);
        return;
    }
    send(scope, request);
}

/// A handle the host issued: a positive integer a JS number represents exactly.
fn handle(value: Local<'_, Value>) -> Option<u64> {
    let number = Local::<v8::Number>::try_from(value).ok()?.value();
    (number.fract() == 0.0 && (1.0..=9_007_199_254_740_991.0).contains(&number))
        .then_some(number as u64)
}

fn updater_check(
    scope: &mut PinScope<'_, '_>,
    args: FunctionCallbackArguments<'_>,
    _: ReturnValue,
) {
    let request = (|| {
        let id = unsigned(args.get(0))?;
        let timeout = args.get(1);
        let timeout_ms = if timeout.is_null() {
            None
        } else {
            let value = timeout.number_value(scope)?;
            (value.is_finite() && value >= 1.0)
                .then_some(value as u64)?
                .into()
        };
        let list = Local::<v8::Array>::try_from(args.get(2)).ok()?;
        let headers = (0..list.length())
            .map(|index| {
                let pair = Local::<v8::Array>::try_from(list.get_index(scope, index)?).ok()?;
                let name = pair.get_index(scope, 0)?;
                let value = pair.get_index(scope, 1)?;
                Some((string(scope, name)?, string(scope, value)?))
            })
            .collect::<Option<Box<[_]>>>()?;
        Some(HostRequest::Updater {
            id,
            request: UpdaterRequest::Check {
                timeout_ms,
                headers,
            },
        })
    })();
    send(scope, request);
}

fn updater_download(
    scope: &mut PinScope<'_, '_>,
    args: FunctionCallbackArguments<'_>,
    _: ReturnValue,
) {
    let request = (|| {
        Some(HostRequest::Updater {
            id: unsigned(args.get(0))?,
            request: UpdaterRequest::Download {
                handle: handle(args.get(1))?,
            },
        })
    })();
    send(scope, request);
}

fn updater_install(
    scope: &mut PinScope<'_, '_>,
    args: FunctionCallbackArguments<'_>,
    _: ReturnValue,
) {
    let request = (|| {
        Some(HostRequest::Updater {
            id: unsigned(args.get(0))?,
            request: UpdaterRequest::Install {
                handle: handle(args.get(1))?,
                relaunch: Local::<v8::Boolean>::try_from(args.get(2)).ok()?.is_true(),
            },
        })
    })();
    send(scope, request);
}

fn updater_close(
    scope: &mut PinScope<'_, '_>,
    args: FunctionCallbackArguments<'_>,
    _: ReturnValue,
) {
    let request = (|| {
        Some(HostRequest::Updater {
            id: unsigned(args.get(0))?,
            request: UpdaterRequest::Close {
                handle: handle(args.get(1))?,
            },
        })
    })();
    send(scope, request);
}

fn update_info<'s>(scope: &mut PinScope<'s, '_>, info: &UpdateInfo) -> Option<Local<'s, Value>> {
    let object = v8::Object::new(scope);
    let handle = v8::Number::new(scope, info.handle as f64);
    set(scope, object, "handle", handle.into())?;
    for (key, text) in [
        ("currentVersion", Some(&info.current_version)),
        ("version", Some(&info.version)),
        ("pubDate", info.pub_date.as_ref()),
        ("notes", info.notes.as_ref()),
    ] {
        if let Some(text) = text {
            let text = v8::String::new(scope, text)?;
            set(scope, object, key, text.into())?;
        }
    }
    let size = v8::Number::new(scope, info.size as f64);
    set(scope, object, "size", size.into())?;
    Some(object.into())
}

/// Encode a download progress event as `(request id, event object)`.
pub(crate) fn updater_event<'s>(
    scope: &mut PinScope<'s, '_>,
    event: &UpdaterEvent,
) -> Option<(Local<'s, Value>, Local<'s, Value>)> {
    let request = v8::Integer::new_from_unsigned(scope, event.request);
    let object = v8::Object::new(scope);
    let kind = |scope: &mut PinScope<'s, '_>, name: &str| {
        let name = v8::String::new(scope, name)?;
        set(scope, object, "event", name.into())
    };
    let number = |scope: &mut PinScope<'s, '_>, key: &str, value: u64| {
        let value = v8::Number::new(scope, value as f64);
        set(scope, object, key, value.into())
    };
    match &event.event {
        UpdateProgress::Started { content_length } => {
            kind(scope, "started")?;
            if let Some(length) = content_length {
                number(scope, "contentLength", *length)?;
            }
        }
        UpdateProgress::Progress {
            chunk_length,
            downloaded,
            total,
        } => {
            kind(scope, "progress")?;
            number(scope, "chunkLength", *chunk_length)?;
            number(scope, "downloaded", *downloaded)?;
            if let Some(total) = total {
                number(scope, "total", *total)?;
            }
        }
        UpdateProgress::Finished => kind(scope, "finished")?,
    }
    Some((request.into(), object.into()))
}

pub(crate) fn reply<'s>(
    scope: &mut PinScope<'s, '_>,
    id: u32,
    result: Result<HostValue, HostError>,
) -> Option<[Local<'s, Value>; 3]> {
    let request = v8::Integer::new_from_unsigned(scope, id);
    let ok = v8::Boolean::new(scope, result.is_ok());
    let payload = match result {
        Ok(HostValue::Clipboard(items)) => array(scope, items.into_vec(), |scope, item| {
            let mime = v8::String::new(scope, &item.mime)?;
            let bytes = bytes_value(scope, item.bytes.to_vec())?;
            Some(v8::Array::new_with_elements(scope, &[mime.into(), bytes]).into())
        })?
        .into(),
        Ok(HostValue::Files(files)) => {
            array(scope, files.into_vec(), |scope, item| file(scope, &item))?.into()
        }
        Ok(HostValue::Done) => v8::undefined(scope).into(),
        Ok(HostValue::Cancelled) => v8::null(scope).into(),
        Ok(HostValue::Updater(UpdaterValue::Available(Some(info)))) => update_info(scope, &info)?,
        Ok(HostValue::Updater(UpdaterValue::Available(None))) => v8::null(scope).into(),
        Ok(HostValue::Updater(UpdaterValue::Done)) => v8::undefined(scope).into(),
        Err(error) => {
            let name = v8::String::new(scope, &error.name)?;
            let message = v8::String::new(scope, &error.message)?;
            v8::Array::new_with_elements(scope, &[name.into(), message.into()]).into()
        }
    };
    Some([request.into(), ok.into(), payload])
}

pub(crate) fn file<'s>(
    scope: &mut PinScope<'s, '_>,
    file: &FileHandle,
) -> Option<Local<'s, Value>> {
    let name = v8::String::new(scope, &file.name)?;
    let mime = v8::String::new(scope, &file.mime)?;
    let modified = v8::Number::new(scope, file.last_modified_ms as f64);
    let bytes = bytes_value(scope, file.bytes.to_vec())?;
    Some(
        v8::Array::new_with_elements(scope, &[name.into(), mime.into(), modified.into(), bytes])
            .into(),
    )
}
