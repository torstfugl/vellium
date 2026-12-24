// SPDX-License-Identifier: MIT
//! Textures the scene and its effect layers are drawn into.

use std::{cell::RefCell, sync::Arc};

use super::tiles::{self, PixelRect};
use crate::{SCENE_FORMAT, extent};

#[derive(Clone, Debug)]
pub(super) struct Target {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    /// Shared by the clones, so [`Targets`] can tell when all are gone.
    lease: Arc<()>,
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

    /// Another target with the same pixels in some areas. The rest is whatever
    /// an earlier layer left.
    pub fn copy(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        targets: &Targets,
        areas: &[PixelRect],
    ) -> Self {
        let target = targets.layer(device, [self.texture.width(), self.texture.height()]);
        for &area in areas {
            let [x, y, ..] = area;
            tiles::copy(encoder, self, [x, y], &target, area);
        }
        target
    }
}
