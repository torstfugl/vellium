// SPDX-License-Identifier: MIT
//! What the window shows until the page has drawn: one plain color, painted by
//! the processor since the graphics drivers may still be loading.

use std::{num::NonZeroU32, sync::Arc};

use softbuffer::{Context, SoftBufferError, Surface};
use winit::window::Window;

pub(super) struct Background {
    surface: Surface<Arc<Window>, Arc<Window>>,
    color: u32,
}

impl Background {
    /// Shows the window with `[red, green, blue]` in it.
    pub fn show(window: &Arc<Window>, [r, g, b]: [u8; 3]) -> Result<Self, SoftBufferError> {
        let context = Context::new(Arc::clone(window))?;
        let mut background = Self {
            surface: Surface::new(&context, Arc::clone(window))?,
            color: u32::from_be_bytes([0, r, g, b]),
        };
        window.set_visible(true);
        background.paint()?;
        Ok(background)
    }

    pub fn paint(&mut self) -> Result<(), SoftBufferError> {
        let size = self.surface.window().inner_size();
        let (Some(width), Some(height)) =
            (NonZeroU32::new(size.width), NonZeroU32::new(size.height))
        else {
            return Ok(());
        };
        self.surface.resize(width, height)?;
        let mut pixels = self.surface.buffer_mut()?;
        pixels.fill(self.color);
        pixels.present()
    }
}
