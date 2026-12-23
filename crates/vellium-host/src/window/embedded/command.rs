// SPDX-License-Identifier: MIT
//! What an embedding app asks of its window, carried out on the event loop.

use std::path::PathBuf;

use vellium_types::native::{DialogRequest, WindowOp};
use winit::{
    dpi::{LogicalSize, PhysicalPosition},
    event::{ElementState, MouseButton, WindowEvent as NativeEvent},
    event_loop::ActiveEventLoop,
    window::{Fullscreen, Icon, ResizeDirection, Window},
};

use super::{App, DragRegions, WindowEvent, WindowMode, drag_regions::Press};

pub type DialogReply = Box<dyn FnOnce(Option<Vec<PathBuf>>) + Send>;
pub type MessageReply = Box<dyn FnOnce(MessageResult) + Send>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MessageIcon {
    Info,
    Warning,
    Error,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MessageButtons {
    Ok,
    OkCancel,
    YesNo,
    YesNoCancel,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MessageResult {
    Ok,
    Cancel,
    Yes,
    No,
}

#[derive(Clone, Debug)]
pub struct MessageBox {
    pub title: String,
    pub text: String,
    pub icon: MessageIcon,
    pub buttons: MessageButtons,
}

impl MessageBox {
    fn dialog(self, parent: &Window) -> rfd::MessageDialog {
        rfd::MessageDialog::new()
            .set_title(self.title)
            .set_description(self.text)
            .set_level(match self.icon {
                MessageIcon::Info => rfd::MessageLevel::Info,
                MessageIcon::Warning => rfd::MessageLevel::Warning,
                MessageIcon::Error => rfd::MessageLevel::Error,
            })
            .set_buttons(match self.buttons {
                MessageButtons::Ok => rfd::MessageButtons::Ok,
                MessageButtons::OkCancel => rfd::MessageButtons::OkCancel,
                MessageButtons::YesNo => rfd::MessageButtons::YesNo,
                MessageButtons::YesNoCancel => rfd::MessageButtons::YesNoCancel,
            })
            .set_parent(parent)
    }
}

impl From<rfd::MessageDialogResult> for MessageResult {
    fn from(result: rfd::MessageDialogResult) -> Self {
        use rfd::MessageDialogResult as Native;
        match result {
            Native::Ok => Self::Ok,
            Native::Yes => Self::Yes,
            Native::No => Self::No,
            Native::Cancel | Native::Custom(_) => Self::Cancel,
        }
    }
}

pub(in crate::window) enum Command {
    PageMessage(String),
    Run(Box<dyn FnOnce() + Send>),
    Close,
    Focus,
    Title(String),
    Icon(Icon),
    Size(f64, f64),
    MinSize(Option<(f64, f64)>),
    Center,
    Resizable(bool),
    Mode(WindowMode),
    Drag,
    Resize(ResizeDirection),
    DragRegions(DragRegions),
    FileDialog(DialogRequest, DialogReply),
    MessageBox(MessageBox, MessageReply),
}

impl App {
    pub(in crate::window) fn embedded_command(
        &mut self,
        events: &ActiveEventLoop,
        command: Command,
    ) {
        let Some(embedded) = &mut self.embedded else {
            return;
        };
        match command {
            Command::PageMessage(text) => {
                return embedded.events.event(WindowEvent::Message(&text));
            }
            Command::Run(work) => return work(),
            Command::DragRegions(regions) => {
                embedded.regions = regions;
                return;
            }
            _ => {}
        }
        let Some(address) = embedded.primary else {
            return;
        };
        if matches!(command, Command::Close) {
            self.request_close(address);
            return;
        }
        let Some(state) = self.windows.get_mut(address) else {
            return;
        };
        let window = state.window.clone();
        match command {
            Command::Focus => state.focus(),
            Command::Title(title) => state.window_op(events, WindowOp::SetTitle(title)),
            Command::Icon(icon) => set_icon(&window, icon),
            Command::Size(width, height) => {
                let _ = window.request_inner_size(LogicalSize::new(width, height));
            }
            Command::MinSize(size) => window.set_min_inner_size(size.map(LogicalSize::<f64>::from)),
            Command::Center => center(&window),
            Command::Resizable(resizable) => window.set_resizable(resizable),
            Command::Mode(mode) => match mode {
                WindowMode::Minimized => state.set_minimized(true),
                WindowMode::Maximized => {
                    state.set_minimized(false);
                    window.set_fullscreen(None);
                    window.set_maximized(true);
                }
                WindowMode::FullScreen => {
                    state.set_minimized(false);
                    window.set_fullscreen(Some(Fullscreen::Borderless(None)));
                }
                WindowMode::Normal if window.is_minimized() == Some(true) => {
                    state.set_minimized(false);
                }
                WindowMode::Normal if window.fullscreen().is_some() => window.set_fullscreen(None),
                WindowMode::Normal => window.set_maximized(false),
            },
            Command::Drag => begin_drag(&window),
            Command::Resize(_)
                if !can_resize(
                    window.is_resizable(),
                    window.is_maximized() || window.fullscreen().is_some(),
                ) => {}
            Command::Resize(edge) => {
                if let Err(error) = window.drag_resize_window(edge) {
                    eprintln!("vellium: could not resize the window: {error}");
                }
            }
            Command::FileDialog(request, reply) if self.request.test_control.is_some() => {
                reply(crate::native::queued_dialog(&request, &self.file_dialogs));
            }
            Command::MessageBox(_, reply) if self.request.test_control.is_some() => {
                reply(MessageResult::Cancel);
            }
            Command::FileDialog(request, reply) => {
                let show = crate::native::system_dialog(request, Some(&window));
                off_loop(move || reply(show()));
            }
            Command::MessageBox(message, reply) => {
                let dialog = message.dialog(&window);
                off_loop(move || reply(dialog.show().into()));
            }
            Command::PageMessage(_)
            | Command::Run(_)
            | Command::Close
            | Command::DragRegions(_) => unreachable!("handled above"),
        }
        self.report_embedded();
    }

    /// Takes a press in a drag region from the page. Returns whether it did.
    pub(in crate::window) fn embedded_press(
        &mut self,
        id: winit::window::WindowId,
        event: &NativeEvent,
    ) -> bool {
        let NativeEvent::MouseInput {
            state: ElementState::Pressed,
            button: MouseButton::Left,
            ..
        } = event
        else {
            return false;
        };
        let Some(embedded) = &mut self.embedded else {
            return false;
        };
        let Some(state) = self
            .windows
            .by_native_id(id)
            .filter(|state| embedded.is_primary(state.address()))
        else {
            return false;
        };
        let Some(point) = state.cursor() else {
            return false;
        };
        match embedded.regions.press(point, std::time::Instant::now()) {
            Press::Page => return false,
            Press::Drag => begin_drag(&state.window),
            Press::ToggleMaximized => {
                let maximized = state.window.is_maximized();
                state.window.set_maximized(!maximized);
            }
        }
        true
    }
}

fn begin_drag(window: &Window) {
    if let Err(error) = window.drag_window() {
        eprintln!("vellium: could not move the window: {error}");
    }
}

/// Centres the window on its monitor. Wayland places windows itself.
pub(super) fn center(window: &Window) {
    let Some(monitor) = window.current_monitor() else {
        return;
    };
    let (origin, screen, size) = (monitor.position(), monitor.size(), window.outer_size());
    let offset = |screen: u32, size: u32| (screen as i32 - size as i32) / 2;
    window.set_outer_position(PhysicalPosition::new(
        origin.x + offset(screen.width, size.width),
        origin.y + offset(screen.height, size.height),
    ));
}

fn set_icon(window: &Window, icon: Icon) {
    #[cfg(windows)]
    {
        use winit::platform::windows::WindowExtWindows;
        window.set_taskbar_icon(Some(icon.clone()));
    }
    window.set_window_icon(Some(icon));
}

/// Native dialogs block their thread, and the page must keep painting.
fn off_loop(work: impl FnOnce() + Send + 'static) {
    if let Err(error) = std::thread::Builder::new()
        .name("vellium-dialog".into())
        .spawn(work)
    {
        eprintln!("vellium: could not open a dialog: {error}");
    }
}

/// Whether the user can resize a window by an edge. Windows ignores the
/// request otherwise, and winit then waits for the end of a resize that never
/// began and refuses every later drag.
fn can_resize(resizable: bool, fills_the_screen: bool) -> bool {
    resizable && !fills_the_screen
}

#[cfg(test)]
mod tests {
    use super::can_resize;

    #[test]
    fn only_a_resizable_window_in_its_normal_state_is_resized_by_an_edge() {
        assert!(can_resize(true, false));
        assert!(!can_resize(true, true));
        assert!(!can_resize(false, false));
    }
}
