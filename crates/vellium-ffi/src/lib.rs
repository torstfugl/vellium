// SPDX-License-Identifier: MIT
//! The native library behind `dotnet/Vellium`: a C ABI over
//! [`vellium_host::embedded`]. [`abi`] lists its rules and functions.

pub mod abi;
mod error;
mod options;
pub mod types;
