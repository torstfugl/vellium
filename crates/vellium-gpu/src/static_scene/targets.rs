// SPDX-License-Identifier: MIT
//! Textures the scene and its effect layers are drawn into.

use std::{cell::RefCell, sync::Arc};

use super::tiles::{self, PixelRect, intersection};
use crate::{SCENE_FORMAT, extent};

#[derive(Clone, Debug)]
pub(super) struct Target {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    /// Shared by the clones, so [`Targets`] can tell when all are gone.
    lease: Arc<()>,
}

/// A target that shows an area of the window from its top left corner on. It
/// can be larger than the area.
#[derive(Clone, Debug)]
pub(super) struct Surface {
    pub target: Target,
    pub area: PixelRect,
}

impl Surface {
    /// Where an area of the window is in the target.
    pub fn within(&self, [x, y, width, height]: PixelRect) -> PixelRect {
        [x - self.area[0], y - self.area[1], width, height]
    }

    pub fn texture_size(&self) -> [u32; 2] {
        [self.target.texture.width(), self.target.texture.height()]
    }

    /// Copy areas into another surface, as far as both show them.
    pub fn copy(&self, encoder: &mut wgpu::CommandEncoder, to: &Self, areas: &[PixelRect]) {
        let shown = areas
            .iter()
            .filter_map(|&area| intersection(intersection(area, self.area)?, to.area));
        for area in shown {
            let [x, y, ..] = self.within(area);
            tiles::copy(encoder, &self.target, [x, y], &to.target, to.within(area));
        }
    }
}

/// The targets of the last frame, for the next one to draw into. A frame with
/// effects needs several of the viewport's size, and Direct3D 12 drivers keep
/// the memory of textures freed every frame for a long time.
#[derive(Debug, Default)]
pub(super) struct Targets(RefCell<Vec<Kept>>);

#[derive(Debug)]
struct Kept {
    target: Target,
    view_formats: &'static [wgpu::TextureFormat],
    used: bool,
}

impl Targets {
    /// A target for an effect layer, with whatever an earlier layer left in it.
    pub fn layer(&self, device: &wgpu::Device, size: [u32; 2]) -> Target {
        self.take(device, size, &[])
    }

    /// Like `layer`, for an area of a window of this size. Sizes go in steps, so
    /// that an area that grows or moves finds the target of the last frame.
    ///
    /// It starts on the grid of tiles that lavapipe draws in. Off that grid,
    /// lavapipe 25.2 left some pixels of a quad out, one draw in many thousand.
    pub fn part(&self, device: &wgpu::Device, area: PixelRect, window: [u32; 2]) -> Surface {
        const STEP: u32 = 256;
        const TILE: u32 = 64;
        let [x, y, width, height] = area;
        let [left, top] = [x % TILE, y % TILE];
        let area = [x - left, y - top, width + left, height + top];
        let size = [0, 1].map(|axis| area[axis + 2].next_multiple_of(STEP).min(window[axis]));
        Surface {
            target: self.layer(device, size),
            area,
        }
    }

    /// A target for the whole scene, with whatever an earlier one left in it.
    pub fn scene(
        &self,
        device: &wgpu::Device,
        size: [u32; 2],
        supports_view_formats: bool,
    ) -> Target {
        self.take(
            device,
            size,
            crate::scene_view_formats(supports_view_formats),
        )
    }

    fn take(
        &self,
        device: &wgpu::Device,
        size: [u32; 2],
        view_formats: &'static [wgpu::TextureFormat],
    ) -> Target {
        let mut kept = self.0.borrow_mut();
        // The GPU runs layers in the order they are encoded, so one that has
        // been composited can make room for the next in the same frame.
        if let Some(free) = kept.iter_mut().find(|kept| {
            Arc::strong_count(&kept.target.lease) == 1
                && kept.view_formats == view_formats
                && [kept.target.texture.width(), kept.target.texture.height()] == size
        }) {
            free.used = true;
            return free.target.clone();
        }
        let target = Target::with_view_formats(device, size, view_formats);
        kept.push(Kept {
            target: target.clone(),
            view_formats,
            used: true,
        });
        target
    }

    /// Drops the targets this frame had no use for.
    pub fn end_frame(&self) {
        self.0
            .borrow_mut()
            .retain_mut(|kept| std::mem::take(&mut kept.used));
    }
}

impl Target {
    pub fn new(device: &wgpu::Device, size: [u32; 2]) -> Self {
        Self::with_view_formats(device, size, &[])
    }

    pub fn scene(device: &wgpu::Device, size: [u32; 2], supports_view_formats: bool) -> Self {
        Self::with_view_formats(
            device,
            size,
            crate::scene_view_formats(supports_view_formats),
        )
    }

    fn with_view_formats(
        device: &wgpu::Device,
        [width, height]: [u32; 2],
        view_formats: &[wgpu::TextureFormat],
    ) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("vellium static render target"),
            size: extent(width, height),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: SCENE_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST,
            view_formats,
        });
        Self {
            view: texture.create_view(&Default::default()),
            texture,
            lease: Arc::default(),
        }
    }

    pub fn pass<'a>(
        &self,
        encoder: &'a mut wgpu::CommandEncoder,
        load: wgpu::LoadOp<wgpu::Color>,
    ) -> wgpu::RenderPass<'a> {
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("vellium static render pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &self.view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        })
    }
}
