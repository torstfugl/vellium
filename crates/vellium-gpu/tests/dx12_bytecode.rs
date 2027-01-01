// SPDX-License-Identifier: MIT
//! Keeps `shaders/dx12.bin` in step with the shaders. `node scripts/shaders.mjs`
//! updates it after a change to a shader, to wgpu or to Vello.

use std::{fs, path::Path};

use ring::digest::{Context, SHA256};

const FILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/shaders/dx12.bin");

/// Our shader sources, and the versions of the crates that bring shaders or
/// translate them.
fn sources() -> Vec<u8> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut hash = Context::new(&SHA256);
    let mut shaders: Vec<_> = fs::read_dir(root.join("shaders"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "wgsl")
        })
        .collect();
    shaders.sort();
    for path in shaders {
        // Git may check the file out with CRLF.
        let source = fs::read_to_string(path).unwrap().replace('\r', "");
        hash.update(source.as_bytes());
    }
    let lock = fs::read_to_string(root.join("../../Cargo.lock")).unwrap();
    for name in ["naga", "vello", "vello_shaders", "wgpu", "wgpu-hal"] {
        let entry = lock.split("[[package]]").find_map(|package| {
            let mut lines = package.trim().lines();
            (lines.next() == Some(&format!("name = \"{name}\""))).then(|| lines.next())?
        });
        hash.update(
            entry
                .unwrap_or_else(|| panic!("Cargo.lock lacks {name}"))
                .as_bytes(),
        );
    }
    hash.finish().as_ref().to_vec()
}

#[test]
fn the_shipped_bytecode_was_made_from_these_shaders() {
    if updating() {
        return;
    }
    let file = fs::read(FILE).unwrap();
    assert!(
        file.starts_with(&sources()),
        "{FILE} is out of date, run node scripts/shaders.mjs on Windows"
    );
}

fn updating() -> bool {
    std::env::var("VELLIUM_UPDATE_SHADERS").as_deref() == Ok("1")
}

#[cfg(windows)]
#[test]
fn a_start_compiles_no_shader() {
    use vellium_gpu::{AdapterPreference, StaticRenderer, record_compiled};

    if std::env::var("VELLIUM_GPU_TESTS").as_deref() != Ok("1") {
        return;
    }
    let compiled = record_compiled(updating(), || {
        let mut renderer =
            pollster::block_on(StaticRenderer::headless_on(AdapterPreference::Auto)).unwrap();
        renderer.build_vello().unwrap();
        renderer.build_effects();
        // Presenting copies the scene to the surface with this pipeline.
        wgpu::util::TextureBlitter::new(renderer.device(), wgpu::TextureFormat::Bgra8UnormSrgb);
    });
    match compiled {
        Some(bundle) if updating() => {
            let mut file = sources();
            file.extend(bundle);
            fs::write(FILE, file).unwrap();
        }
        Some(_) => panic!("{FILE} lacks shaders, run node scripts/shaders.mjs"),
        None => {}
    }
}
