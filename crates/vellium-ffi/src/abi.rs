// SPDX-License-Identifier: MIT
//! The exported functions.
//!
//! - A window is an opaque pointer from [`vellium_window_new`]. Any thread may
//!   use it until [`vellium_window_free`], which must not race another call.
//! - Every call returns a [`Status`] and no panic leaves the library.
//! - Text and structs passed in stay the caller's and are copied. Nothing
//!   handed out needs freeing.
//! - Window calls run on the thread inside [`vellium_window_run`] after the call
//!   returns, so a call from a callback never re-enters the window.
#![allow(unsafe_code)]

use std::{ffi::c_void, sync::Arc};

use vellium_host::embedded::{DragRegions, EmbeddedWindow, Rect, WindowEvent, WindowEvents};

use crate::{
    error::{self, Error, Status, guard},
    options::{self, DialogText, OptionText},
    types::{
        Area, Backend, Bytes, EventCallback, EventKind, ExchangeCallback, FileCallback, FileDialog,
        Header, MessageBox, MessageCallback, Options, PostCallback, Request, Text, WindowInfo,
    },
};

/// Both sides check this before anything else.
pub const ABI_VERSION: u32 = 4;

#[derive(Debug, Default)]
pub struct Window(EmbeddedWindow);

type WindowPtr = *const Window;

/// One request that waits for its answer. Any thread may use it.
#[derive(Debug)]
pub struct Exchange(vellium_net::Exchange);

/// # Safety
/// `window` is null or came from [`vellium_window_new`] and is not freed.
unsafe fn window<'a>(window: WindowPtr) -> Result<&'a EmbeddedWindow, Error> {
    // SAFETY: the caller passes null or a live window.
    unsafe { window.as_ref() }
        .map(|window| &window.0)
        .ok_or_else(|| Error::argument("the window is null"))
}

/// # Safety
/// `value` is null or points to a valid `T` for the duration of the call.
unsafe fn reference<'a, T>(value: *const T) -> Result<&'a T, Error> {
    // SAFETY: the caller passes null or a valid pointer.
    unsafe { value.as_ref() }.ok_or_else(|| Error::argument("a struct pointer is null"))
}

/// # Safety
/// `data` is null or points to `len` readable values for the duration of the call.
unsafe fn slice<'a, T>(data: *const T, len: usize) -> &'a [T] {
    if data.is_null() || len == 0 {
        return &[];
    }
    // SAFETY: the caller passes `len` readable values.
    unsafe { std::slice::from_raw_parts(data, len) }
}

impl Text {
    const NONE: Self = Self {
        data: std::ptr::null(),
        len: 0,
    };

    fn borrow(text: &str) -> Self {
        Self {
            data: text.as_ptr(),
            len: text.len(),
        }
    }

    /// # Safety
    /// The text is readable for the duration of the call it was passed to.
    unsafe fn copy(self) -> Result<Option<String>, Error> {
        if self.data.is_null() {
            return Ok(None);
        }
        // SAFETY: the caller passes `len` readable bytes.
        let bytes = unsafe { slice(self.data, self.len) };
        String::from_utf8(bytes.to_vec())
            .map(Some)
            .map_err(|_| Error::argument("text is not UTF-8"))
    }

    /// # Safety
    /// As for [`Text::copy`].
    unsafe fn required(self) -> Result<String, Error> {
        // SAFETY: forwarded to the caller.
        unsafe { self.copy() }?.ok_or_else(|| Error::argument("required text is null"))
    }
}

/// The caller's pointer, handed back to its callbacks and never read here.
struct Context(*mut c_void);

// SAFETY: the pointer is only passed back. The ABI requires callbacks that
// accept it on any thread.
unsafe impl Send for Context {}
// SAFETY: as above.
unsafe impl Sync for Context {}

/// Calls back once: with the answer, or with `missed` if dropped without one.
struct Reply<T, F: Fn(*mut c_void, T)> {
    context: Context,
    call: F,
    missed: Option<T>,
}

impl<T, F: Fn(*mut c_void, T)> Reply<T, F> {
    fn new(context: *mut c_void, missed: T, call: F) -> Self {
        Self {
            context: Context(context),
            call,
            missed: Some(missed),
        }
    }

    fn send(mut self, value: T) {
        self.missed = Some(value);
    }
}

impl<T, F: Fn(*mut c_void, T)> Drop for Reply<T, F> {
    fn drop(&mut self) {
        if let Some(value) = self.missed.take() {
            (self.call)(self.context.0, value);
        }
    }
}

impl Bytes {
    fn borrow(bytes: &[u8]) -> Self {
        Self {
            data: bytes.as_ptr(),
            len: bytes.len(),
        }
    }
}

/// The caller's functions behind [`vellium_net::Backend`].
struct AppBackend {
    context: Context,
    functions: Backend,
}

// SAFETY: the functions are only called, and the ABI requires ones that work on
// any thread. The pointer next to them is `context` again.
unsafe impl Send for AppBackend {}
// SAFETY: as above.
unsafe impl Sync for AppBackend {}

impl vellium_net::Backend for AppBackend {
    fn request(
        &self,
        request: vellium_net::BackendRequest<'_>,
        exchange: vellium_net::Exchange,
    ) -> Box<dyn vellium_net::Listener> {
        let headers: Vec<_> = request
            .headers
            .iter()
            .map(|(name, value)| Header {
                name: Bytes::borrow(name.as_str().as_bytes()),
                value: Bytes::borrow(value.as_bytes()),
            })
            .collect();
        let raw = Request {
            method: Text::borrow(request.method.as_str()),
            url: Text::borrow(request.url.as_str()),
            headers: headers.as_ptr(),
            header_count: headers.len(),
            body: Bytes::borrow(request.body),
        };
        let exchange = Box::into_raw(Box::new(Exchange(exchange)));
        // SAFETY: the caller of vellium_window_run keeps the functions and the
        // context valid until that returns, and it waits for open requests.
        // What the request points to outlives this call.
        let context = unsafe { (self.functions.request)(self.context.0, exchange, &raw) };
        Box::new(AppListener {
            context: Context(context),
            writable: self.functions.writable,
            closed: self.functions.closed,
        })
    }
}

struct AppListener {
    context: Context,
    writable: ExchangeCallback,
    closed: ExchangeCallback,
}

impl vellium_net::Listener for AppListener {
    fn writable(&self) {
        // SAFETY: the context is what `request` returned for this exchange,
        // and `closed` has not been called yet.
        unsafe { (self.writable)(self.context.0) }
    }
}

impl Drop for AppListener {
    fn drop(&mut self) {
        // SAFETY: as above. Dropping is the only place that calls it.
        unsafe { (self.closed)(self.context.0) }
    }
}

struct Events {
    callback: EventCallback,
    context: Context,
    window: EmbeddedWindow,
}

impl Events {
    fn call(&self, kind: EventKind, text: Text) -> bool {
        let info = self.window.info().map(info).unwrap_or_default();
        // SAFETY: the caller of vellium_window_run keeps the callback and its
        // context valid until that returns. Both references outlive this call.
        unsafe { (self.callback)(self.context.0, kind, &info, text) != 0 }
    }
}

impl WindowEvents for Events {
    fn event(&self, event: WindowEvent<'_>) {
        let (kind, text) = match event {
            WindowEvent::Created => (EventKind::Created, Text::NONE),
            WindowEvent::Shown => (EventKind::Shown, Text::NONE),
            WindowEvent::Changed(_) => (EventKind::Changed, Text::NONE),
            WindowEvent::Message(text) => (EventKind::Message, Text::borrow(text)),
            WindowEvent::Closed => (EventKind::Closed, Text::NONE),
        };
        self.call(kind, text);
    }

    fn allows_close(&self) -> bool {
        self.call(EventKind::Closing, Text::NONE)
    }

    fn allows_shutdown(&self) -> bool {
        self.call(EventKind::ShutdownRequested, Text::NONE)
    }
}

fn info(info: vellium_host::embedded::WindowInfo) -> WindowInfo {
    let (x, y) = info.position.unwrap_or_default();
    WindowInfo {
        native_handle: info.native_handle,
        width: info.size.0,
        height: info.size.1,
        scale: info.scale,
        x,
        y,
        mode: options::mode_value(info.mode),
        focused: info.focused.into(),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn vellium_abi_version() -> u32 {
    ABI_VERSION
}

/// Loads the graphics drivers in the background for a later
/// [`vellium_window_run`].
#[unsafe(no_mangle)]
pub extern "C" fn vellium_prepare() -> Status {
    guard(|| vellium_host::embedded::prepare().map_err(Error::failed))
}

/// Copies this thread's last error as UTF-8 and returns its full length. Call
/// with a capacity of 0 to learn the length.
///
/// # Safety
/// `buffer` has room for `capacity` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vellium_last_error(buffer: *mut u8, capacity: usize) -> usize {
    let message = error::last();
    let count = message.len().min(capacity);
    if !buffer.is_null() && count > 0 {
        // SAFETY: the caller passes room for `capacity` bytes, and the message
        // is a fresh allocation.
        unsafe { std::ptr::copy_nonoverlapping(message.as_ptr(), buffer, count) };
    }
    message.len()
}

/// # Safety
/// `out` is valid for a write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vellium_window_new(out: *mut *mut Window) -> Status {
    guard(|| {
        if out.is_null() {
            return Err(Error::argument("the result pointer is null"));
        }
        // SAFETY: checked for null, and the caller passes a valid pointer.
        unsafe { out.write(Box::into_raw(Box::default())) };
        Ok(())
    })
}

/// # Safety
/// `window` is null, or a live window no other call is using.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vellium_window_free(window: *mut Window) -> Status {
    guard(|| {
        if !window.is_null() {
            // SAFETY: vellium_window_new made it with Box, and the caller
            // gives up the pointer.
            drop(unsafe { Box::from_raw(window) });
        }
        Ok(())
    })
}

/// Opens the window and blocks until it has closed and its threads have
/// stopped. Works once per process. Windows needs a single-threaded COM
/// apartment and macOS the main thread. `backend` may be null.
///
/// # Safety
/// `window` is live, `options` is valid, `callback` accepts `context` until
/// this returns, and so do the functions of `backend` with theirs.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vellium_window_run(
    window: WindowPtr,
    options: *const Options,
    backend: *const Backend,
    callback: Option<EventCallback>,
    context: *mut c_void,
) -> Status {
    guard(|| {
        // SAFETY: the caller passes a live window and valid options whose text
        // is readable for this call.
        let (window, raw) = unsafe { (self::window(window)?, reference(options)?) };
        let callback = callback.ok_or_else(|| Error::argument("the callback is null"))?;
        // SAFETY: as above.
        let text = unsafe {
            OptionText {
                url: raw.url.required()?,
                html: raw.html.copy()?,
                cookies: raw.cookies.copy()?,
                app_name: raw.app_name.copy()?,
                title: raw.title.copy()?,
                icon: raw.icon.copy()?,
                data_directory: raw.data_directory.copy()?,
                asset_root: raw.asset_root.copy()?,
                test_control: raw.test_control.copy()?,
            }
        };
        let options = options::window(raw, text)?;
        let events = Events {
            callback,
            context: Context(context),
            window: window.clone(),
        };
        // SAFETY: the caller passes null or a valid backend.
        let backend = unsafe { backend.as_ref() }.map(|functions| {
            let backend = AppBackend {
                context: Context(functions.context),
                functions: *functions,
            };
            vellium_net::serve(&options.document.url, Arc::new(backend))
        });
        let result = window.run(options, Arc::new(events)).map_err(Error::failed);
        // Waits until no callback can come any more.
        drop(backend);
        result
    })
}

/// # Safety
/// `exchange` is null or live.
unsafe fn exchange<'a>(exchange: *const Exchange) -> Result<&'a vellium_net::Exchange, Error> {
    // SAFETY: the caller passes null or a live exchange.
    unsafe { exchange.as_ref() }
        .map(|exchange| &exchange.0)
        .ok_or_else(|| Error::argument("the exchange is null"))
}

/// Sends the status and headers of the answer. It comes first, once.
///
/// # Safety
/// `exchange` is live and `headers` holds `count` readable headers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vellium_exchange_respond(
    exchange: *const Exchange,
    status: u32,
    headers: *const Header,
    count: usize,
) -> Status {
    guard(|| {
        // SAFETY: the caller passes a live exchange and readable headers.
        let (exchange, headers) = unsafe { (self::exchange(exchange)?, slice(headers, count)) };
        let headers = headers.iter().map(|header| {
            // SAFETY: as above.
            unsafe {
                (
                    slice(header.name.data, header.name.len),
                    slice(header.value.data, header.value.len),
                )
            }
        });
        let status = u16::try_from(status).unwrap_or_default();
        Ok(exchange.respond(status, headers)?)
    })
}

/// Adds to the body. The bytes are always copied and sent. If `room` becomes 0,
/// wait for `writable` before the next write.
///
/// # Safety
/// `exchange` is live, `bytes` is readable and `room` is valid for a write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vellium_exchange_write(
    exchange: *const Exchange,
    bytes: Bytes,
    room: *mut u8,
) -> Status {
    guard(|| {
        if room.is_null() {
            return Err(Error::argument("the result pointer is null"));
        }
        // SAFETY: the caller passes a live exchange and readable bytes.
        let (exchange, bytes) =
            unsafe { (self::exchange(exchange)?, slice(bytes.data, bytes.len)) };
        let has_room = exchange.write(bytes.to_vec())?;
        // SAFETY: checked for null, and the caller passes a valid pointer.
        unsafe { room.write(has_room.into()) };
        Ok(())
    })
}

/// Ends the answer. With `whole` 0 the page sees a failed request.
///
/// # Safety
/// `exchange` is live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vellium_exchange_finish(exchange: *const Exchange, whole: u8) -> Status {
    // SAFETY: the caller passes a live exchange.
    guard(|| Ok(unsafe { self::exchange(exchange)? }.finish(whole != 0)?))
}

/// Breaks the answer off if it has not finished.
///
/// # Safety
/// `exchange` is null, or live and not in use by another call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vellium_exchange_free(exchange: *mut Exchange) -> Status {
    guard(|| {
        if !exchange.is_null() {
            // SAFETY: AppBackend made it with Box, and the caller gives up the
            // pointer.
            drop(unsafe { Box::from_raw(exchange) });
        }
        Ok(())
    })
}

/// # Safety
/// `window` is live and `out` is valid for a write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vellium_window_info(window: WindowPtr, out: *mut WindowInfo) -> Status {
    guard(|| {
        // SAFETY: the caller passes a live window.
        let window = unsafe { self::window(window)? };
        if out.is_null() {
            return Err(Error::argument("the result pointer is null"));
        }
        let state = window
            .info()
            .ok_or(vellium_host::embedded::WindowClosed)
            .map(info)?;
        // SAFETY: checked for null, and the caller passes a valid pointer.
        unsafe { out.write(state) };
        Ok(())
    })
}

/// # Safety
/// `window` is live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vellium_window_close(window: WindowPtr) -> Status {
    // SAFETY: the caller passes a live window.
    guard(|| Ok(unsafe { self::window(window)? }.close()?))
}

/// # Safety
/// `window` is live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vellium_window_focus(window: WindowPtr) -> Status {
    // SAFETY: the caller passes a live window.
    guard(|| Ok(unsafe { self::window(window)? }.focus()?))
}

/// # Safety
/// `window` is live and `title` is readable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vellium_window_set_title(window: WindowPtr, title: Text) -> Status {
    // SAFETY: the caller passes a live window and readable text.
    guard(|| unsafe { Ok(self::window(window)?.set_title(title.required()?)?) })
}

/// Reads a PNG or ICO file.
///
/// # Safety
/// `window` is live and `path` is readable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vellium_window_set_icon(window: WindowPtr, path: Text) -> Status {
    guard(|| {
        // SAFETY: the caller passes a live window and readable text.
        let (window, path) = unsafe { (self::window(window)?, path.required()?) };
        Ok(window.set_icon(options::icon(&path)?)?)
    })
}

/// # Safety
/// `window` is live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vellium_window_set_size(
    window: WindowPtr,
    width: f64,
    height: f64,
) -> Status {
    guard(|| {
        if !(width >= 1.0 && height >= 1.0) {
            return Err(Error::argument("the window needs a size"));
        }
        // SAFETY: the caller passes a live window.
        Ok(unsafe { self::window(window)? }.set_size(width, height)?)
    })
}

/// 0 by 0 removes the minimum.
///
/// # Safety
/// `window` is live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vellium_window_set_min_size(
    window: WindowPtr,
    width: f64,
    height: f64,
) -> Status {
    // SAFETY: the caller passes a live window.
    guard(|| Ok(unsafe { self::window(window)? }.set_min_size(options::min_size(width, height))?))
}

/// # Safety
/// `window` is live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vellium_window_center(window: WindowPtr) -> Status {
    // SAFETY: the caller passes a live window.
    guard(|| Ok(unsafe { self::window(window)? }.center()?))
}

/// # Safety
/// `window` is live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vellium_window_set_resizable(window: WindowPtr, resizable: u8) -> Status {
    // SAFETY: the caller passes a live window.
    guard(|| Ok(unsafe { self::window(window)? }.set_resizable(resizable != 0)?))
}

/// Takes a [`WindowInfo::mode`] value. Normal goes one step back: a minimized
/// window returns to what it was, others leave full screen or maximized.
///
/// # Safety
/// `window` is live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vellium_window_set_mode(window: WindowPtr, mode: u32) -> Status {
    // SAFETY: the caller passes a live window.
    guard(|| Ok(unsafe { self::window(window)? }.set_mode(options::mode(mode)?)?))
}

/// Moves the window with the pointer. Call it while the button is down.
///
/// # Safety
/// `window` is live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vellium_window_begin_drag(window: WindowPtr) -> Status {
    // SAFETY: the caller passes a live window.
    guard(|| Ok(unsafe { self::window(window)? }.begin_drag()?))
}

/// Edges count clockwise from the top: 0 top, 1 top right, up to 7 top left.
///
/// # Safety
/// `window` is live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vellium_window_begin_resize(window: WindowPtr, edge: u32) -> Status {
    // SAFETY: the caller passes a live window.
    guard(|| Ok(unsafe { self::window(window)? }.begin_resize(options::edge(edge)?)?))
}

/// Presses in `drag` but not in `exclude` move the window instead of reaching
/// the page. Replaces the earlier regions.
///
/// # Safety
/// `window` is live and both arrays hold as many areas as their counts say.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vellium_window_set_drag_regions(
    window: WindowPtr,
    drag: *const Area,
    drag_count: usize,
    exclude: *const Area,
    exclude_count: usize,
) -> Status {
    guard(|| {
        // SAFETY: the caller passes a live window and arrays of those lengths.
        let (window, drag, exclude) = unsafe {
            (
                self::window(window)?,
                slice(drag, drag_count),
                slice(exclude, exclude_count),
            )
        };
        let rects = |areas: &[Area]| {
            areas
                .iter()
                .map(|area| Rect {
                    x: area.x,
                    y: area.y,
                    width: area.width,
                    height: area.height,
                })
                .collect()
        };
        Ok(window.set_drag_regions(DragRegions::new(rects(drag), rects(exclude)))?)
    })
}

/// Reaches the page's `window.external.receiveMessage` callbacks, unless the
/// page has not loaded yet.
///
/// # Safety
/// `window` is live and `message` is readable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vellium_window_send_message(window: WindowPtr, message: Text) -> Status {
    // SAFETY: the caller passes a live window and readable text.
    guard(|| unsafe { Ok(self::window(window)?.send_message(message.required()?)?) })
}

/// Runs `callback` on the window's thread.
///
/// # Safety
/// `window` is live and `callback` accepts `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vellium_window_post(
    window: WindowPtr,
    callback: PostCallback,
    context: *mut c_void,
) -> Status {
    guard(|| {
        let reply = Reply::new(context, 0, move |context, ran| {
            // SAFETY: the caller passes a callback that accepts this context.
            unsafe { callback(context, ran) }
        });
        // SAFETY: the caller passes a live window.
        Ok(unsafe { self::window(window)? }.post(move || reply.send(1))?)
    })
}

/// Shows a file dialog without blocking the window.
///
/// # Safety
/// `window` is live, `request` is valid and `callback` accepts `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vellium_window_file_dialog(
    window: WindowPtr,
    request: *const FileDialog,
    callback: FileCallback,
    context: *mut c_void,
) -> Status {
    guard(|| {
        let reply = Reply::new(context, Vec::<String>::new(), move |context, paths| {
            let paths: Vec<_> = paths.iter().map(|path| Text::borrow(path)).collect();
            // SAFETY: the caller passes a callback that accepts this context.
            // The texts borrow `paths`, which outlives the call.
            unsafe { callback(context, paths.as_ptr(), paths.len()) }
        });
        // SAFETY: the caller passes a live window and a valid request whose
        // text is readable for this call.
        let (window, request) = unsafe {
            let raw = reference(request)?;
            let text = DialogText {
                title: raw.title.copy()?,
                directory: raw.directory.copy()?,
                file_name: raw.file_name.copy()?,
                filters: raw.filters.copy()?,
            };
            (
                self::window(window)?,
                options::file_dialog(raw.kind, raw.multiple != 0, text)?,
            )
        };
        let done = Box::new(move |paths: Option<Vec<std::path::PathBuf>>| {
            let paths = paths.unwrap_or_default();
            reply.send(
                paths
                    .into_iter()
                    .map(|path| path.to_string_lossy().into_owned())
                    .collect(),
            );
        });
        Ok(window.file_dialog(request, done)?)
    })
}

/// Shows a message without blocking the window.
///
/// # Safety
/// `window` is live, `request` is valid and `callback` accepts `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vellium_window_message_box(
    window: WindowPtr,
    request: *const MessageBox,
    callback: MessageCallback,
    context: *mut c_void,
) -> Status {
    const CANCEL: i32 = 1;
    guard(|| {
        let reply = Reply::new(context, CANCEL, move |context, result| {
            // SAFETY: the caller passes a callback that accepts this context.
            unsafe { callback(context, result) }
        });
        // SAFETY: the caller passes a live window and a valid request whose
        // text is readable for this call.
        let (window, message) = unsafe {
            let raw = reference(request)?;
            let message = options::message_box(raw, raw.title.copy()?, raw.text.copy()?)?;
            (self::window(window)?, message)
        };
        let done = Box::new(move |result| reply.send(options::message_result(result)));
        Ok(window.message_box(message, done)?)
    })
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Mutex,
        atomic::{AtomicI32, Ordering},
    };

    use super::*;

    #[test]
    fn a_missing_window_is_an_argument_error_with_a_message() {
        let mut buffer = [0; 8];
        // SAFETY: null is allowed for the window, and the buffer has that room.
        let (status, length) = unsafe {
            (
                vellium_window_close(std::ptr::null()),
                vellium_last_error(buffer.as_mut_ptr(), buffer.len()),
            )
        };
        assert_eq!(status, Status::InvalidArgument);
        assert_eq!(&buffer, b"the wind");
        assert_eq!(length, "the window is null".len());
    }

    #[test]
    fn a_callback_runs_once_even_when_its_call_fails() {
        unsafe extern "C" fn posted(context: *mut c_void, ran: i32) {
            // SAFETY: the test passes its counter, which outlives the call.
            unsafe { &*context.cast::<AtomicI32>() }.fetch_add(1 + ran * 100, Ordering::SeqCst);
        }
        let calls = AtomicI32::new(0);
        let mut window = std::ptr::null_mut();
        // SAFETY: the pointers are valid, and the window is freed once, last.
        unsafe {
            assert_eq!(vellium_window_new(&mut window), Status::Ok);
            let context = (&raw const calls).cast_mut().cast();
            assert_eq!(
                vellium_window_post(window, posted, context),
                Status::NotOpen
            );
            assert_eq!(
                vellium_window_post(std::ptr::null(), posted, context),
                Status::InvalidArgument
            );
            assert_eq!(vellium_window_free(window), Status::Ok);
        }
        assert_eq!(calls.into_inner(), 2);
    }

    #[test]
    fn a_backend_answers_through_the_c_functions() {
        unsafe extern "C" fn request(
            context: *mut c_void,
            exchange: *mut Exchange,
            request: *const Request,
        ) -> *mut c_void {
            // SAFETY: the pointers are valid during the call, and the exchange
            // is freed once, last.
            unsafe {
                let request = &*request;
                let accept = slice(request.headers, request.header_count)
                    .iter()
                    .find(|header| slice(header.name.data, header.name.len) == b"accept")
                    .unwrap();
                let mut room = 0;
                let status = vellium_exchange_write(exchange, accept.value, &mut room);
                assert_eq!(status, Status::InvalidArgument, "nothing before the head");
                let head = Header {
                    name: Bytes::borrow(b"Content-Type"),
                    value: Bytes::borrow(b"text/plain"),
                };
                let status = vellium_exchange_respond(exchange, 200, &head, 1);
                assert_eq!(status, Status::Ok);
                for text in [request.method, request.url] {
                    let bytes = Bytes {
                        data: text.data,
                        len: text.len,
                    };
                    let status = vellium_exchange_write(exchange, bytes, &mut room);
                    assert_eq!((status, room), (Status::Ok, 1));
                }
                let large = vec![b'.'; 2 << 20];
                let status = vellium_exchange_write(exchange, Bytes::borrow(&large), &mut room);
                assert_eq!((status, room), (Status::Ok, 0));
                assert_eq!(vellium_exchange_finish(exchange, 1), Status::Ok);
                assert_eq!(vellium_exchange_finish(exchange, 1), Status::NotOpen);
                assert_eq!(vellium_exchange_free(exchange), Status::Ok);
            }
            context
        }
        unsafe extern "C" fn writable(context: *mut c_void) {
            // SAFETY: as for `closed`.
            unsafe { &*context.cast::<AtomicI32>() }.fetch_add(100, Ordering::SeqCst);
        }
        unsafe extern "C" fn closed(context: *mut c_void) {
            // SAFETY: the test passes its counter, which outlives the backend.
            unsafe { &*context.cast::<AtomicI32>() }.fetch_add(1, Ordering::SeqCst);
        }
        let calls = AtomicI32::new(0);
        let functions = Backend {
            context: (&raw const calls).cast_mut().cast(),
            request,
            writable,
            closed,
        };
        let backend = AppBackend {
            context: Context(functions.context),
            functions,
        };
        let url = url::Url::parse("http://ffi.test/").unwrap();
        let guard = vellium_net::serve(&url, Arc::new(backend));
        let policy = vellium_net::Allowlist::new(&[], Some(url.clone()));
        let (head, body) = vellium_net::fetch_blocking(policy, url, &|| false).unwrap();
        assert_eq!(head.headers, [("content-type".into(), "text/plain".into())]);
        assert!(body.starts_with(b"GEThttp://ffi.test/."));
        assert_eq!(body.len(), 19 + (2 << 20));
        drop(guard);
        assert_eq!(calls.into_inner(), 101, "writable once and closed once");
    }

    #[test]
    fn a_dismissed_dialog_answers_with_no_paths() {
        unsafe extern "C" fn chosen(context: *mut c_void, paths: *const Text, count: usize) {
            // SAFETY: the test passes its list, and the paths are valid here.
            unsafe {
                let texts = slice(paths, count).iter().map(|text| text.copy().unwrap());
                (*context.cast::<Mutex<Vec<Vec<_>>>>())
                    .lock()
                    .unwrap()
                    .push(texts.collect());
            }
        }
        let answers: Mutex<Vec<Vec<Option<String>>>> = Mutex::default();
        // SAFETY: null is allowed for the window and the request.
        let status = unsafe {
            vellium_window_file_dialog(
                std::ptr::null(),
                std::ptr::null(),
                chosen,
                (&raw const answers).cast_mut().cast(),
            )
        };
        assert_eq!(status, Status::InvalidArgument);
        assert_eq!(answers.into_inner().unwrap(), [Vec::new()]);
    }
}
