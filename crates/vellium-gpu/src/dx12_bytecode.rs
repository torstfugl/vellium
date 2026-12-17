// SPDX-License-Identifier: MIT
//! Compiled Direct3D 12 shaders, shipped in `shaders/dx12.bin`.
//!
//! wgpu compiles HLSL with FXC, which needs seconds for Vellium's and Vello's
//! shaders, on every start. The bytecode depends only on the HLSL, so one copy
//! works on every adapter. A shader that is not in the file compiles as usual.
//! `node scripts/shaders.mjs` rewrites the file on Windows, and
//! `tests/dx12_bytecode.rs` fails when that is due.

use std::sync::{Mutex, Once};

use ring::digest::{Context, SHA256};
use wgpu::hal::dx12::{BytecodeStore, ShaderSource, set_bytecode_store};

type Key = [u8; 32];

/// The file starts with a digest of what the shaders are made from.
static FILE: &[u8] = include_bytes!("../shaders/dx12.bin");
const INDEX_ENTRY: usize = size_of::<Key>() + 4;

struct Recording {
    /// Compile even what the file has, to write it anew.
    all: bool,
    compiled: Vec<(Key, Vec<u8>)>,
}

static RECORDING: Mutex<Option<Recording>> = Mutex::new(None);

struct Shipped;

impl BytecodeStore for Shipped {
    fn load(&self, source: ShaderSource<'_>) -> Option<Vec<u8>> {
        let recording = RECORDING.lock().unwrap();
        if recording.as_ref().is_some_and(|recording| recording.all) {
            return None;
        }
        find(FILE.get(size_of::<Key>()..)?, &key(source)).map(<[u8]>::to_vec)
    }

    fn compiled(&self, source: ShaderSource<'_>, bytecode: &[u8]) {
        if crate::startup::enabled() {
            eprintln!("vellium-startup compiled {} with FXC", source.entry_point);
        }
        if let Some(recording) = &mut *RECORDING.lock().unwrap() {
            recording.compiled.push((key(source), bytecode.to_vec()));
        }
    }
}

pub(crate) fn install() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        set_bytecode_store(Box::new(Shipped));
    });
}

fn key(source: ShaderSource<'_>) -> Key {
    let mut hash = Context::new(&SHA256);
    for part in [source.profile, source.entry_point, source.hlsl] {
        hash.update(&(part.len() as u64).to_le_bytes());
        hash.update(part.as_bytes());
    }
    hash.finish().as_ref().try_into().expect("SHA-256 length")
}

/// A bundle is a count, an index of keys and end offsets sorted by key, then
/// the bytecode.
fn find<'a>(bundle: &'a [u8], key: &Key) -> Option<&'a [u8]> {
    let (count, rest) = bundle.split_first_chunk::<4>()?;
    let (index, data) = rest.split_at_checked(u32::from_le_bytes(*count) as usize * INDEX_ENTRY)?;
    let entries = index.as_chunks::<INDEX_ENTRY>().0;
    let end = |at: usize| {
        let bytes = entries[at]
            .last_chunk()
            .expect("an entry ends in its offset");
        u32::from_le_bytes(*bytes) as usize
    };
    let at = entries
        .binary_search_by(|entry| entry[..key.len()].cmp(key))
        .ok()?;
    data.get(at.checked_sub(1).map_or(0, end)..end(at))
}

fn bundle(mut shaders: Vec<(Key, Vec<u8>)>) -> Vec<u8> {
    shaders.sort();
    shaders.dedup();
    let mut out = (shaders.len() as u32).to_le_bytes().to_vec();
    let mut end = 0;
    for (key, bytecode) in &shaders {
        end += bytecode.len() as u32;
        out.extend(key);
        out.extend(end.to_le_bytes());
    }
    out.extend(shaders.into_iter().flat_map(|(_, bytecode)| bytecode));
    out
}

/// Return the shaders `work` had to compile as a bundle, or None if it
/// compiled nothing. With `all`, nothing comes from the shipped file.
#[doc(hidden)]
pub fn record_compiled(all: bool, work: impl FnOnce()) -> Option<Vec<u8>> {
    *RECORDING.lock().unwrap() = Some(Recording {
        all,
        compiled: Vec::new(),
    });
    work();
    let compiled = RECORDING.lock().unwrap().take()?.compiled;
    (!compiled.is_empty()).then(|| bundle(compiled))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bundle_finds_each_shader_by_everything_that_shapes_it() {
        let source = |hlsl, entry_point| ShaderSource {
            hlsl,
            entry_point,
            profile: "ps_5_1",
        };
        let shaders = [("a", "main"), ("b", "main"), ("a", "other")];
        let file = bundle(
            shaders
                .iter()
                .enumerate()
                .map(|(index, &(hlsl, entry))| {
                    (key(source(hlsl, entry)), vec![index as u8; index + 1])
                })
                .collect(),
        );
        for (index, &(hlsl, entry)) in shaders.iter().enumerate() {
            let found = find(&file, &key(source(hlsl, entry))).unwrap();
            assert_eq!(found, vec![index as u8; index + 1]);
        }
        assert!(find(&file, &key(source("b", "other"))).is_none());
        assert!(find(&[], &key(source("a", "main"))).is_none());
    }
}
