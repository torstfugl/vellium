# Local changes to wgpu-hal 30.0.2

The source is the crates.io release, without its examples and lock file.

`src/dx12/bytecode.rs` is new, and `src/dx12/device.rs` calls it. An app can
set a store that supplies compiled shader bytecode and hears about every shader
that still had to be compiled. Vellium ships the bytecode of its own shaders
this way, because FXC needs seconds for them. wgpu has no pipeline cache on
Direct3D 12.

Nothing changes while no store is set, or when the instance has the DEBUG flag.
