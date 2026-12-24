// SPDX-License-Identifier: MIT
//! The planes that `transform-style: preserve-3d` keeps apart in depth.

use crate::{InversePlane, Matrix, TransformId, TransformNode};

/// A transform node in a 3D context.
#[derive(Clone, Copy, Debug)]
pub struct Plane {
    /// The outermost node of the context.
    pub context: TransformId,
    pub transform: TransformId,
    /// A node in the plane that the whole context lies flat in.
    pub around: Option<TransformId>,
}

/// For each transform node, the plane that what is in its space lies in. Empty
/// when nothing keeps its depth.
pub fn planes(transforms: &[TransformNode]) -> Box<[Option<Plane>]> {
    if !transforms.iter().any(|node| node.preserve_3d) {
        return Box::default();
    }
    let mut planes: Vec<Option<Plane>> = vec![None; transforms.len()];
    for (i, node) in transforms.iter().enumerate().skip(1) {
        let parent = node.parent.0 as usize;
        let transform = TransformId(i as u32);
        planes[i] = match planes[parent] {
            Some(plane) if transforms[parent].preserve_3d && !node.flattens => {
                Some(Plane { transform, ..plane })
            }
            around if node.preserve_3d => Some(Plane {
                context: transform,
                transform,
                around: around.map(|_| node.parent),
            }),
            around => around,
        };
    }
    planes.into()
}

/// The plane of a transform node and those around it, from the inside out.
pub fn planes_of(planes: &[Option<Plane>], transform: TransformId) -> impl Iterator<Item = Plane> {
    let plane = |id: TransformId| planes.get(id.0 as usize).copied().flatten();
    std::iter::successors(plane(transform), move |inner| plane(inner.around?))
}

/// Planes closer than this many pixels count as one.
pub const COPLANAR: f64 = 1e-2;

/// Z/W of a plane, which is affine in projected X/W and Y/W. `None` if the
/// plane is seen from its edge.
pub fn plane_depth(world: Matrix) -> Option<[f64; 3]> {
    let InversePlane(inverse) = InversePlane::new(world)?;
    let z = [world[0][2], world[1][2], world[3][2]].map(f64::from);
    Some(std::array::from_fn(|column| {
        (0..3).map(|i| z[i] * inverse[i][column]).sum()
    }))
}
