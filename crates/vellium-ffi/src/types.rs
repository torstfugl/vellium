// SPDX-License-Identifier: MIT
//! The structs that cross the ABI. Fields only ever get added at the end, and
//! any change bumps [`ABI_VERSION`](crate::abi::ABI_VERSION).

use std::ffi::c_void;

/// UTF-8 text the caller owns, valid for the duration of the call it is passed
/// to. A null pointer with length 0 means "not set".
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Text {
    pub data: *const u8,
    pub len: usize,
}

/// Bytes the caller owns, like [`Text`].
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Bytes {
    pub data: *const u8,
    pub len: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Header {
    pub name: Bytes,
    pub value: Bytes,
}

/// What a page asks its own server.
#[repr(C)]
#[derive(Debug)]
pub struct Request {
    pub method: Text,
    pub url: Text,
    pub headers: *const Header,
    pub header_count: usize,
    pub body: Bytes,
}

/// Answers the requests that the page makes to its own origin, instead of a
/// server there. WebSockets still go to the network. The callbacks run on a few
/// I/O threads that every request shares, so they have to return at once, and
/// they must not unwind.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Backend {
    pub context: *mut c_void,
    pub request: RequestCallback,
    pub writable: ExchangeCallback,
    pub closed: ExchangeCallback,
}

/// Takes over `exchange` and frees it with `vellium_exchange_free`. `request`
/// is only valid during the call. The result is what the other callbacks get.
pub type RequestCallback = unsafe extern "C" fn(
    context: *mut c_void,
    exchange: *mut crate::abi::Exchange,
    request: *const Request,
) -> *mut c_void;

/// `writable`: a write that asked to wait can go on. `closed`: nobody waits for
/// the answer any more. It comes exactly once, last, also after a complete
/// answer.
pub type ExchangeCallback = unsafe extern "C" fn(exchange_context: *mut c_void);

/// CSS pixels.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Area {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[repr(C)]
#[derive(Debug)]
pub struct Options {
    pub url: Text,
    /// The page's HTML, if the app has it. Vellium requests it otherwise.
    pub html: Text,
    /// `Set-Cookie` values that go with `html`, one per line.
    pub cookies: Text,
    /// Names the page's storage and the window's class.
    pub app_name: Text,
    pub title: Text,
    pub icon: Text,
    pub data_directory: Text,
    /// A folder with the static files the URL's server has at its root.
    pub asset_root: Text,
    /// Development only: serve Vellium's test-control protocol at this path.
    pub test_control: Text,
    /// Logical pixels, like every size here.
    pub width: u32,
    pub height: u32,
    /// 0 for no minimum.
    pub min_width: u32,
    pub min_height: u32,
    /// A [`WindowInfo::mode`] value.
    pub mode: u32,
    /// -1 for off, 0 for any free port.
    pub dev_tools_port: i32,
    pub center: u8,
    pub chromeless: u8,
    pub resizable: u8,
    /// Take the keyboard on opening.
    pub activate: u8,
    /// Open at once with this color, 0xRRGGBB, or -1 to wait for the page.
    pub background: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct WindowInfo {
    /// HWND, NSView pointer, X11 window ID or wl_surface pointer.
    pub native_handle: usize,
    pub width: f64,
    pub height: f64,
    pub scale: f64,
    /// The outer position in physical pixels. 0 where it is unknown (Wayland).
    pub x: i32,
    pub y: i32,
    /// 0 normal, 1 minimized, 2 maximized, 3 full screen.
    pub mode: u32,
    pub focused: u8,
}

/// Window events, as the first argument of [`EventCallback`].
#[repr(u32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EventKind {
    Created = 0,
    Shown = 1,
    /// `info` has the new state.
    Changed = 2,
    /// `text` has the page's message.
    Message = 3,
    /// Return 0 to keep the window open.
    Closing = 4,
    /// The system asked the app to quit. Return 0 to refuse.
    ShutdownRequested = 5,
    Closed = 6,
}

/// Called on the thread that runs the window. `info` and `text` are only valid
/// during the call. The result matters to `Closing` and `ShutdownRequested`.
/// It must not unwind.
pub type EventCallback = unsafe extern "C" fn(
    context: *mut c_void,
    kind: EventKind,
    info: *const WindowInfo,
    text: Text,
) -> i32;

/// Called exactly once, even when the call that takes it fails. `ran` is 0 if
/// the window closed first.
pub type PostCallback = unsafe extern "C" fn(context: *mut c_void, ran: i32);

/// Called exactly once on any thread, even when the call that takes it fails.
/// `paths` is valid during the call. `count` is 0 when nothing was chosen.
pub type FileCallback =
    unsafe extern "C" fn(context: *mut c_void, paths: *const Text, count: usize);

/// Called exactly once on any thread, even when the call that takes it fails.
/// `result` is 0 OK, 1 cancel, 2 yes or 3 no.
pub type MessageCallback = unsafe extern "C" fn(context: *mut c_void, result: i32);

#[repr(C)]
#[derive(Debug)]
pub struct FileDialog {
    pub title: Text,
    pub directory: Text,
    pub file_name: Text,
    /// Lines of `name|ext|ext`, with bare extensions.
    pub filters: Text,
    /// 0 opens files, 1 saves one, 2 picks a folder.
    pub kind: u32,
    pub multiple: u8,
}

#[repr(C)]
#[derive(Debug)]
pub struct MessageBox {
    pub title: Text,
    pub text: Text,
    /// 0 info, 1 warning, 2 error.
    pub icon: u32,
    /// 0 OK, 1 OK and cancel, 2 yes and no, 3 yes, no and cancel.
    pub buttons: u32,
}

#[cfg(all(test, target_pointer_width = "64"))]
mod tests {
    use super::*;

    /// dotnet/Vellium.Tests/AbiTests.cs asserts the same sizes.
    #[test]
    fn structs_keep_their_layout() {
        assert_eq!(size_of::<Text>(), 16);
        assert_eq!(size_of::<Area>(), 16);
        assert_eq!(size_of::<Header>(), 32);
        assert_eq!(size_of::<Request>(), 64);
        assert_eq!(size_of::<Backend>(), 32);
        assert_eq!(size_of::<Options>(), 176);
        assert_eq!(size_of::<WindowInfo>(), 48);
        assert_eq!(size_of::<FileDialog>(), 72);
        assert_eq!(size_of::<MessageBox>(), 40);
    }
}
