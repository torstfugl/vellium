//! A Vellium addition, see PATCHES.md. FXC takes seconds to compile a large
//! shader, and its output does not depend on the adapter or the driver, so an
//! app can ship it.

use alloc::{boxed::Box, vec::Vec};
use std::sync::OnceLock;

use super::CompiledShader;

/// The HLSL that naga wrote and how it is compiled. Equal sources give equal bytecode.
#[derive(Clone, Copy, Debug)]
pub struct ShaderSource<'a> {
    pub hlsl: &'a str,
    pub entry_point: &'a str,
    /// Such as `ps_5_1`.
    pub profile: &'a str,
}

/// Where compiled shaders come from and go to.
pub trait BytecodeStore: Send + Sync {
    /// Bytecode to use instead of compiling.
    fn load(&self, source: ShaderSource<'_>) -> Option<Vec<u8>>;
    /// The store had nothing and the shader was compiled.
    fn compiled(&self, source: ShaderSource<'_>, bytecode: &[u8]);
}

static STORE: OnceLock<Box<dyn BytecodeStore>> = OnceLock::new();

/// Set the process's store. Only the first call has an effect. Returns whether
/// this was it.
pub fn set_bytecode_store(store: Box<dyn BytecodeStore>) -> bool {
    STORE.set(store).is_ok()
}

pub(super) fn compile(
    source: ShaderSource<'_>,
    compile: impl FnOnce() -> Result<CompiledShader, crate::PipelineError>,
) -> Result<CompiledShader, crate::PipelineError> {
    let Some(store) = STORE.get() else {
        return compile();
    };
    if let Some(bytecode) = store.load(source) {
        return Ok(CompiledShader::Precompiled(bytecode));
    }
    let shader = compile()?;
    let bytecode = shader.create_native_shader();
    if !bytecode.pShaderBytecode.is_null() {
        // SAFETY: `shader` owns the bytes the pointer and length describe.
        let bytes = unsafe {
            core::slice::from_raw_parts(bytecode.pShaderBytecode.cast(), bytecode.BytecodeLength)
        };
        store.compiled(source, bytes);
    }
    Ok(shader)
}
