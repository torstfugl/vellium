// SPDX-License-Identifier: MIT
//! The buffers and bind groups that draws read, kept from frame to frame. A
//! frame with one changed letter writes a few kilobytes, and a new buffer and
//! seven new bind groups for them took a third of the time to prepare the draw.

use std::{cell::RefCell, ops::Range};

use super::Raster;

/// What a draw reads from its buffer, in the order of the bindings. The last one
/// has a different length in most frames, so it is bound to the buffer's end.
pub(super) struct Parts<'a> {
    pub viewport: [f32; 4],
    pub transforms: &'a [u8],
    pub clips: &'a [u8],
    pub place: [f32; 4],
    pub instances: &'a [u8],
}

#[derive(Clone)]
pub(super) struct Groups {
    pub state: wgpu::BindGroup,
    pub place: wgpu::BindGroup,
}

struct DrawBuffer {
    buffer: wgpu::Buffer,
    /// What the groups were made for.
    ranges: [Range<u64>; 5],
    paths: wgpu::TextureView,
    groups: Groups,
}

#[derive(Default)]
struct Kept {
    /// Buffers of the frame being encoded, which must not be written again
    /// before it is submitted.
    busy: Vec<DrawBuffer>,
    free: Vec<DrawBuffer>,
    /// Each with whether this frame uses it.
    textures: Vec<(wgpu::TextureView, wgpu::BindGroup, bool)>,
}

#[derive(Default)]
pub(super) struct DrawData(RefCell<Kept>);

impl DrawData {
    /// Uploads the data of a draw and returns the groups to draw it with. They
    /// hold until the next [`Self::end_frame`].
    pub fn upload(
        &self,
        (device, queue): (&wgpu::Device, &wgpu::Queue),
        raster: &Raster,
        parts: Parts<'_>,
        paths: &wgpu::TextureView,
    ) -> Result<Groups, crate::Error> {
        let limits = device.limits();
        let alignment = u64::from(
            limits
                .min_storage_buffer_offset_alignment
                .max(limits.min_uniform_buffer_offset_alignment),
        );
        let slices = [
            ("viewport", bytemuck::bytes_of(&parts.viewport)),
            ("transforms", parts.transforms),
            ("clips", parts.clips),
            ("place", bytemuck::bytes_of(&parts.place)),
            ("instances", parts.instances),
        ];
        let mut contents = Vec::with_capacity(
            slices.iter().map(|part| part.1.len()).sum::<usize>() + 5 * alignment as usize,
        );
        let mut ranges = [const { 0..0 }; 5];
        for (range, (label, bytes)) in ranges.iter_mut().zip(slices) {
            if bytes.len() as u64 > limits.max_storage_buffer_binding_size {
                return Err(format!("vellium {label} exceed the GPU storage binding limit").into());
            }
            contents.resize(contents.len().next_multiple_of(alignment as usize), 0);
            *range = contents.len() as u64..(contents.len() + bytes.len()) as u64;
            contents.extend_from_slice(bytes);
        }
        let needed = contents.len() as u64;
        let mut kept = self.0.borrow_mut();
        let old = kept.free.pop();
        let (buffer, known) = match old {
            Some(old) if old.buffer.size() >= needed => (old.buffer.clone(), Some(old)),
            _ => {
                let size = needed.next_power_of_two().max(1 << 16);
                let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("vellium draw data"),
                    size: size.min(limits.max_buffer_size).max(needed),
                    usage: wgpu::BufferUsages::UNIFORM
                        | wgpu::BufferUsages::STORAGE
                        | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                (buffer, None)
            }
        };
        let rest = &mut ranges[4];
        rest.end = buffer
            .size()
            .min(rest.start + limits.max_storage_buffer_binding_size);
        // Bytes past the instances of this draw are never read.
        queue.write_buffer(&buffer, 0, &contents);
        let used = match known {
            Some(known) if known.ranges == ranges && known.paths == *paths => known,
            _ => DrawBuffer {
                groups: raster.groups(device, &buffer, &ranges, paths),
                buffer,
                ranges,
                paths: paths.clone(),
            },
        };
        let groups = used.groups.clone();
        kept.busy.push(used);
        Ok(groups)
    }

    /// A group for each texture that draws sample.
    pub fn textures(
        &self,
        device: &wgpu::Device,
        raster: &Raster,
        views: &[wgpu::TextureView],
    ) -> Vec<wgpu::BindGroup> {
        let known = &mut self.0.borrow_mut().textures;
        let mut group = |view: &wgpu::TextureView| {
            if let Some((_, group, used)) = known.iter_mut().find(|(known, ..)| known == view) {
                *used = true;
                return group.clone();
            }
            let group = raster.texture_group(device, view);
            known.push((view.clone(), group.clone(), true));
            group
        };
        views.iter().map(&mut group).collect()
    }

    /// After the draws are submitted. Keeps one buffer and the textures that
    /// they used, so that others can go.
    pub fn end_frame(&self) {
        let kept = &mut *self.0.borrow_mut();
        if let Some(largest) = kept.busy.drain(..).max_by_key(|used| used.buffer.size()) {
            kept.free = vec![largest];
        }
        kept.textures
            .retain_mut(|(_, _, used)| std::mem::take(used));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AdapterPreference, SCENE_FORMAT, StaticRenderer};

    #[test]
    fn a_frame_like_the_last_one_makes_nothing_new() {
        if std::env::var("VELLIUM_GPU_TESTS").as_deref() != Ok("1") {
            return;
        }
        let gpu = pollster::block_on(StaticRenderer::headless_on(AdapterPreference::Auto)).unwrap();
        let (device, raster, data) = (gpu.device(), &gpu.raster, DrawData::default());
        let view = || {
            super::super::resources::texture(device, [1, 1], SCENE_FORMAT)
                .create_view(&Default::default())
        };
        let (paths, atlas, image) = (view(), view(), view());
        let upload = |clips: usize, instances: usize, paths| {
            let parts = Parts {
                viewport: [1.0; 4],
                transforms: &[1; 112],
                clips: &vec![2; clips * 128],
                place: [3.0; 4],
                instances: &vec![4; instances * 320],
            };
            let gpu = (device, gpu.queue());
            data.upload(gpu, raster, parts, paths).unwrap()
        };
        let first = upload(2, 80, &paths);
        let textures = data.textures(device, raster, &[atlas.clone(), image]);
        // What this frame reads can't be written over before it is submitted.
        assert!(upload(2, 80, &paths).state != first.state);
        data.end_frame();
        assert_eq!(data.0.borrow().free.len(), 1);
        let groups = data.0.borrow().free[0].groups.clone();
        assert!(upload(2, 95, &paths).state == groups.state);
        assert!(data.textures(device, raster, std::slice::from_ref(&atlas))[0] == textures[0]);
        data.end_frame();
        // The image is gone, and the last frame did not draw it.
        assert_eq!(data.0.borrow().textures.len(), 1);
        for (clips, instances, paths) in [(3, 95, &paths), (3, 95, &atlas), (3, 9000, &atlas)] {
            let before = data.0.borrow().free[0].groups.clone();
            assert!(upload(clips, instances, paths).state != before.state);
            data.end_frame();
        }
    }
}
