// SPDX-License-Identifier: MIT
//! Vellium: on Windows a blob can stand for one face of an installed font, as `DirectWrite`
//! has it: one font of a collection file, or one named instance of a variable font. The blob
//! has the whole file, and this tells which face.

use alloc::{sync::Arc, vec::Vec};

use linebender_resource_handle::Blob;

/// One face of an installed font.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InstalledFace {
    /// The index of its font in the file.
    pub index: u32,
    /// The weight of its letters, which its `OS/2` table can have wrong.
    pub weight: f32,
    /// Where an instance is on all axes. A style does not move it, as in Chromium.
    pub settings: Option<Vec<([u8; 4], f32)>>,
}

#[cfg(windows)]
static FACES: std::sync::RwLock<alloc::collections::BTreeMap<u64, Arc<InstalledFace>>> =
    std::sync::RwLock::new(alloc::collections::BTreeMap::new());

/// Has the blob with this ID stand for this face.
#[cfg(windows)]
pub fn set_installed_face(blob: u64, face: InstalledFace) {
    let mut faces = FACES
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    faces.insert(blob, Arc::new(face));
}

/// The face that the blob with this ID stands for.
pub fn installed_face(_blob: u64) -> Option<Arc<InstalledFace>> {
    #[cfg(windows)]
    {
        let faces = FACES
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        faces.get(&_blob).cloned()
    }
    #[cfg(not(windows))]
    None
}

/// Whether the blob stands for another font of its file than this one.
pub fn stands_for_another(blob: &Blob<u8>, index: u32) -> bool {
    cfg!(windows)
        && blob.data().starts_with(b"ttcf")
        && installed_face(blob.id()).is_some_and(|face| face.index != index)
}
