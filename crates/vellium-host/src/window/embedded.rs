// SPDX-License-Identifier: MIT
//! A window inside another app's process. The app calls [`EmbeddedWindow`]
//! from any thread. Everything it asks for runs on the event loop, and so do
//! its [`WindowEvents`].

#[cfg(windows)]
mod background;
mod command;
mod drag_regions;

use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use vellium_gpu::WindowGraphics;
use vellium_types::{
    host::{Embedder, MessageReceiver},
    native::DialogRequest,
};
use winit::{
    event_loop::EventLoopProxy,
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
    window::{Fullscreen, Window, WindowAttributes},
};

pub use self::{
    command::{DialogReply, MessageBox, MessageButtons, MessageIcon, MessageReply, MessageResult},
    drag_regions::{DragRegions, Rect},
};
pub use vellium_types::native::DialogRequest as FileDialog;
pub use winit::window::ResizeDirection;

pub(super) use self::command::Command;
use super::{App, DocumentSource, Event, WindowAddress, WindowRequest, run_window_detailed};
use crate::{HostError, UrlDocument, failure};

/// How the window occupies the screen.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum WindowMode {
    #[default]
    Normal,
    Minimized,
    Maximized,
    FullScreen,
}

/// The window's last observed state.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowInfo {
    pub mode: WindowMode,
    pub focused: bool,
    /// The outer position in physical pixels, when the window system tells.
    pub position: Option<(i32, i32)>,
    /// The content size in logical pixels.
    pub size: (f64, f64),
    pub scale: f64,
    /// HWND, NSView pointer, X11 window ID or wl_surface pointer.
    pub native_handle: usize,
}

#[derive(Debug)]
pub enum WindowEvent<'a> {
    /// The native window exists but is still hidden.
    Created,
    /// The first frame is on screen.
    Shown,
    /// Mode, focus, position, size or scale changed.
    Changed(WindowInfo),
    /// The page called `window.external.sendMessage`.
    Message(&'a str),
    /// The window is gone. The loop ends once its threads have stopped.
    Closed,
}

/// Calls to the embedding app, all on the event loop's thread.
pub trait WindowEvents: Send + Sync {
    fn event(&self, event: WindowEvent<'_>);
    /// The user, the page or the app wants to close the window. False keeps it.
    fn allows_close(&self) -> bool;
    /// The system menu asked the app to quit. False keeps it running. True
    /// closes the window, which asks [`WindowEvents::allows_close`] too.
    fn allows_shutdown(&self) -> bool;
}

#[derive(Clone, Debug)]
pub struct EmbedOptions {
    pub document: UrlDocument,
    pub min_size: Option<(f64, f64)>,
    pub center: bool,
    pub decorations: bool,
    /// Take the keyboard on opening. Wayland compositors decide this alone.
    pub activate: bool,
    pub mode: WindowMode,
    pub icon: Option<WindowIcon>,
    /// Open the window as soon as it exists, filled with this red, green and
    /// blue until the page has drawn. Only Windows does so.
    pub background: Option<[u8; 3]>,
    /// Where the page's storage and script cache live.
    pub data_directory: Option<PathBuf>,
    /// Listen for Chrome DevTools on this loopback address.
    pub inspector: Option<SocketAddr>,
    /// Serve the test-control protocol here. Dialogs and the clipboard are
    /// then simulated.
    pub test_control: Option<PathBuf>,
}

/// The event loop is not running, or the window has closed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WindowClosed;

#[derive(Default)]
struct Link {
    events: Mutex<Option<EventLoopProxy<Event>>>,
    receiver: Mutex<Option<MessageReceiver>>,
    info: Mutex<Option<WindowInfo>>,
}

impl Link {
    fn send(&self, command: Command) -> Result<(), WindowClosed> {
        let events = self.events.lock().unwrap().clone().ok_or(WindowClosed)?;
        events
            .send_event(Event::Embedded(command))
            .map_err(|_| WindowClosed)
    }

    fn disconnect(&self) {
        self.events.lock().unwrap().take();
        self.receiver.lock().unwrap().take();
        self.info.lock().unwrap().take();
    }
}

impl Embedder for Link {
    fn message(&self, message: String) {
        let _ = self.send(Command::PageMessage(message));
    }

    fn connect(&self, receiver: MessageReceiver) {
        *self.receiver.lock().unwrap() = Some(receiver);
    }
}

static PREPARED: Mutex<Option<WindowGraphics>> = Mutex::new(None);

/// Loads the graphics drivers in the background for the window the app will
/// open. Worth calling first thing in an app that has more to start.
pub fn prepare() -> Result<(), HostError> {
    let gpu =
        crate::runtime::resolve_gpu_config(None).map_err(|error| failure("GpuError", error))?;
    let mut prepared = PREPARED.lock().unwrap();
    if prepared.is_none() {
        *prepared = early_graphics(gpu);
    }
    Ok(())
}

/// Linux needs the event loop's display first.
fn early_graphics(gpu: vellium_gpu::GpuSelectionConfig) -> Option<WindowGraphics> {
    cfg!(windows).then(|| WindowGraphics::with_config(gpu).find_adapters_early())
}

/// The app's handle on its window.
#[derive(Clone, Default)]
pub struct EmbeddedWindow(Arc<Link>);

impl std::fmt::Debug for EmbeddedWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EmbeddedWindow")
            .field("info", &self.info())
            .finish()
    }
}

impl EmbeddedWindow {
    /// Opens the window and runs the event loop on this thread until it
    /// closes. A process can do this once, and macOS needs its main thread.
    pub fn run(
        &self,
        options: EmbedOptions,
        events: Arc<dyn WindowEvents>,
    ) -> Result<(), HostError> {
        let inspector = options
            .inspector
            .map(|address| crate::inspector::Inspector::bind(address, false))
            .transpose()
            .map_err(|error| failure("InspectorError", error))?;
        let gpu =
            crate::runtime::resolve_gpu_config(None).map_err(|error| failure("GpuError", error))?;
        let request = WindowRequest {
            input: DocumentSource::Url(options.document.clone()),
            width: None,
            height: None,
            title: None,
            gpu_adapter: gpu.preference,
            exit_after_first_frame: false,
            test_control: options.test_control.clone(),
            record_journal: None,
            forced_layout: false,
            debug_overlays: Default::default(),
            overlay_chord: inspector.is_some(),
            native: None,
        };
        // The page still has to load, which leaves time to load the drivers.
        let prepared = PREPARED.lock().unwrap().take();
        let graphics = prepared.or_else(|| early_graphics(gpu));
        let embedded = Embedded {
            graphics,
            link: self.0.clone(),
            events,
            options,
            primary: None,
            #[cfg(windows)]
            background: None,
            regions: Default::default(),
        };
        let result = run_window_detailed(
            request,
            Vec::new(),
            Some(gpu),
            false,
            inspector,
            Some(embedded),
        );
        self.0.disconnect();
        result.map_err(super::WindowRunError::into_host)
    }

    pub fn info(&self) -> Option<WindowInfo> {
        *self.0.info.lock().unwrap()
    }

    /// Sends a string to the page's `receiveMessage` callbacks. A page that
    /// has not loaded yet does not get it.
    pub fn send_message(&self, message: String) -> Result<(), WindowClosed> {
        if self.0.events.lock().unwrap().is_none() {
            return Err(WindowClosed);
        }
        if let Some(receiver) = &*self.0.receiver.lock().unwrap() {
            receiver(message);
        }
        Ok(())
    }

    /// Runs `work` on the event loop. It is dropped unrun if the loop ends first.
    pub fn post(&self, work: impl FnOnce() + Send + 'static) -> Result<(), WindowClosed> {
        self.0.send(Command::Run(Box::new(work)))
    }

    /// Asks [`WindowEvents::allows_close`], then closes.
    pub fn close(&self) -> Result<(), WindowClosed> {
        self.0.send(Command::Close)
    }

    pub fn focus(&self) -> Result<(), WindowClosed> {
        self.0.send(Command::Focus)
    }

    pub fn set_title(&self, title: String) -> Result<(), WindowClosed> {
        self.0.send(Command::Title(title))
    }

    pub fn set_icon(&self, icon: WindowIcon) -> Result<(), WindowClosed> {
        self.0.send(Command::Icon(icon.0))
    }

    pub fn set_size(&self, width: f64, height: f64) -> Result<(), WindowClosed> {
        self.0.send(Command::Size(width, height))
    }

    pub fn set_min_size(&self, size: Option<(f64, f64)>) -> Result<(), WindowClosed> {
        self.0.send(Command::MinSize(size))
    }

    pub fn center(&self) -> Result<(), WindowClosed> {
        self.0.send(Command::Center)
    }

    pub fn set_resizable(&self, resizable: bool) -> Result<(), WindowClosed> {
        self.0.send(Command::Resizable(resizable))
    }

    /// [`WindowMode::Normal`] goes one step back: a minimized window returns
    /// to what it was, and any other leaves full screen or maximized.
    pub fn set_mode(&self, mode: WindowMode) -> Result<(), WindowClosed> {
        self.0.send(Command::Mode(mode))
    }

    /// Moves the window with the pointer until its button is released.
    pub fn begin_drag(&self) -> Result<(), WindowClosed> {
        self.0.send(Command::Drag)
    }

    pub fn begin_resize(&self, edge: ResizeDirection) -> Result<(), WindowClosed> {
        self.0.send(Command::Resize(edge))
    }

    /// Presses in these areas move the window and do not reach the page.
    pub fn set_drag_regions(&self, regions: DragRegions) -> Result<(), WindowClosed> {
        self.0.send(Command::DragRegions(regions))
    }

    /// Shows a file dialog without blocking the loop. `reply` runs on another
    /// thread, and is dropped if the loop ends before the dialog opens.
    pub fn file_dialog(
        &self,
        request: DialogRequest,
        reply: DialogReply,
    ) -> Result<(), WindowClosed> {
        self.0.send(Command::FileDialog(request, reply))
    }

    /// Like [`EmbeddedWindow::file_dialog`], for a message.
    pub fn message_box(
        &self,
        message: MessageBox,
        reply: MessageReply,
    ) -> Result<(), WindowClosed> {
        self.0.send(Command::MessageBox(message, reply))
    }
}

#[derive(Clone, Debug)]
pub struct WindowIcon(winit::window::Icon);

impl WindowIcon {
    /// Reads a PNG or ICO file.
    pub fn load(path: &Path) -> Result<Self, HostError> {
        crate::icon::load_icon_file(path)
            .map(Self)
            .map_err(|error| failure("IconError", format_args!("{}: {error}", path.display())))
    }
}

/// The event loop's side of an [`EmbeddedWindow`].
pub(crate) struct Embedded {
    pub(super) graphics: Option<WindowGraphics>,
    link: Arc<Link>,
    events: Arc<dyn WindowEvents>,
    options: EmbedOptions,
    primary: Option<WindowAddress>,
    #[cfg(windows)]
    background: Option<background::Background>,
    regions: DragRegions,
}

impl Embedded {
    pub(super) fn listen(&self, events: EventLoopProxy<Event>) {
        *self.link.events.lock().unwrap() = Some(events);
    }

    pub(super) fn data_directory(&self) -> Option<PathBuf> {
        self.options.data_directory.clone()
    }

    pub(super) fn page(&self) -> Arc<dyn Embedder> {
        self.link.clone()
    }

    pub(super) fn icon(&self) -> Option<winit::window::Icon> {
        self.options.icon.clone().map(|icon| icon.0)
    }

    pub(super) fn attributes(&self, mut attrs: WindowAttributes) -> WindowAttributes {
        attrs = attrs
            .with_decorations(self.options.decorations)
            .with_active(self.options.activate);
        if let Some(size) = self.options.min_size {
            attrs = attrs.with_min_inner_size(winit::dpi::LogicalSize::<f64>::from(size));
        }
        // Windows squares the corners of a window that draws its own frame.
        #[cfg(windows)]
        if !self.options.decorations {
            use winit::platform::windows::{CornerPreference, WindowAttributesExtWindows};
            attrs = attrs.with_corner_preference(CornerPreference::Round);
        }
        attrs
    }

    /// The primary window exists and is hidden.
    pub(super) fn created(&mut self, address: WindowAddress, window: &Arc<Window>) {
        self.primary = Some(address);
        if self.options.center {
            command::center(window);
        }
        match self.options.mode {
            WindowMode::Maximized => window.set_maximized(true),
            WindowMode::Minimized => window.set_minimized(true),
            WindowMode::FullScreen => window.set_fullscreen(Some(Fullscreen::Borderless(None))),
            WindowMode::Normal => {}
        }
        *self.link.info.lock().unwrap() = Some(observe(window, self.options.activate));
        self.events.event(WindowEvent::Created);
        #[cfg(windows)]
        if let Some(color) = self.options.background
            && self.options.mode != WindowMode::Minimized
        {
            let _show = vellium_gpu::StartupSpan::new("show-background");
            // Without it the window waits for the page.
            self.background = background::Background::show(window, color).ok();
        }
    }

    /// Fills the window again after a change, until the page has drawn.
    #[cfg(windows)]
    pub(super) fn paint_background(&mut self) {
        if let Some(background) = &mut self.background {
            let _ = background.paint();
        }
    }

    pub(super) fn is_primary(&self, address: WindowAddress) -> bool {
        self.primary == Some(address)
    }

    pub(super) fn shown(&mut self) {
        #[cfg(windows)]
        self.background.take();
        self.events.event(WindowEvent::Shown);
    }

    pub(super) fn allows_close(&self) -> bool {
        self.events.allows_close()
    }

    pub(super) fn closed(&mut self) {
        self.primary = None;
        #[cfg(windows)]
        self.background.take();
        self.link.disconnect();
        self.events.event(WindowEvent::Closed);
    }

    fn report(&self, window: &Window, focused: bool) {
        let info = observe(window, focused);
        let previous = self.link.info.lock().unwrap().replace(info);
        if previous != Some(info) {
            self.events.event(WindowEvent::Changed(info));
        }
    }
}

impl App {
    /// Quits as the embedding app decides. False when this is a standalone app.
    pub(super) fn embedded_quit(&mut self) -> bool {
        let Some(embedded) = &self.embedded else {
            return false;
        };
        if embedded.events.allows_shutdown()
            && let Some(primary) = embedded.primary
        {
            self.request_close(primary);
        }
        true
    }

    /// The app's other windows close with its primary one.
    pub(super) fn close_embedded(&mut self, address: WindowAddress) {
        let Some(embedded) = &mut self.embedded else {
            return;
        };
        if embedded.is_primary(address) {
            embedded.closed();
            let others: Vec<_> = self
                .windows
                .ordered()
                .into_iter()
                .map(|(address, _)| *address)
                .collect();
            for address in others {
                self.close(address);
            }
        }
    }

    /// Tells the embedding app what an event or a command changed.
    pub(super) fn report_embedded(&mut self) {
        if let Some(embedded) = &self.embedded
            && let Some(address) = embedded.primary
            && let Some(window) = self.windows.get_mut(address)
        {
            embedded.report(&window.window, window.focused);
        }
    }
}

fn observe(window: &Window, focused: bool) -> WindowInfo {
    let mode = if window.is_minimized() == Some(true) {
        WindowMode::Minimized
    } else if window.fullscreen().is_some() {
        WindowMode::FullScreen
    } else if window.is_maximized() {
        WindowMode::Maximized
    } else {
        WindowMode::Normal
    };
    let scale = window.scale_factor();
    let size = window.inner_size().to_logical(scale);
    WindowInfo {
        mode,
        focused,
        position: window.outer_position().ok().map(Into::into),
        size: (size.width, size.height),
        scale,
        native_handle: window
            .window_handle()
            .map_or(0, |handle| native_handle(handle.as_raw())),
    }
}

fn native_handle(handle: RawWindowHandle) -> usize {
    match handle {
        RawWindowHandle::Win32(handle) => handle.hwnd.get() as usize,
        RawWindowHandle::AppKit(handle) => handle.ns_view.as_ptr() as usize,
        RawWindowHandle::Xlib(handle) => handle.window as usize,
        RawWindowHandle::Xcb(handle) => handle.window.get() as usize,
        RawWindowHandle::Wayland(handle) => handle.surface.as_ptr() as usize,
        _ => 0,
    }
}
