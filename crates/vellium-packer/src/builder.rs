// SPDX-License-Identifier: MIT
//! Serializes `.velpak` archives in memory (the format in `vellium_types::pack`).

use std::collections::BTreeMap;
use std::path::Path;

use vellium_types::pack::v2;
use vellium_types::pack::{
    BUILTIN_MIMES, MIME_CUSTOM, PACK_DATA_ALIGN, PACK_ENTRY_DATA_ALIGN, PACK_HEADER_SIZE,
    PackEntry, PackHeader, fnv1a_64, is_valid_pack_path, mime_id_for_extension, mime_id_from_str,
};

use crate::PackerError;

/// MIME specification for an `.velpak` entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MimeSpec {
    Builtin(u16),
    Custom(String),
}

impl MimeSpec {
    /// Picks a built-in MIME ID when possible, falling back to a custom string.
    pub fn from_mime(mime: &str) -> Self {
        match mime_id_from_str(mime) {
            Some(id) => Self::Builtin(id),
            None => Self::Custom(mime.to_owned()),
        }
    }

    /// Infers a MIME spec from a filesystem path's extension.
    pub fn from_path(path: &Path) -> Self {
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        if ext.eq_ignore_ascii_case("xml") {
            return Self::Custom("application/xml".to_owned());
        }
        Self::Builtin(mime_id_for_extension(ext))
    }
}

/// Builds a version 1 `.velpak` binary archive in memory.
#[derive(Debug, Default)]
pub struct PackBuilder {
    entries: BTreeMap<String, (MimeSpec, Vec<u8>)>,
}

impl PackBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts an entry at a canonical pack path (e.g. `"/assets/app.js"`).
    ///
    /// Rejects invalid paths and duplicates.
    pub fn add_entry(
        &mut self,
        path: impl Into<String>,
        mime: MimeSpec,
        data: Vec<u8>,
    ) -> Result<(), PackerError> {
        let path = path.into();
        if !is_valid_pack_path(&path) {
            return Err(PackerError::InvalidPackPath { path });
        }
        if self.entries.contains_key(&path) {
            return Err(PackerError::DuplicatePackPath { path });
        }
        if let MimeSpec::Builtin(id) = mime
            && usize::from(id) >= BUILTIN_MIMES.len()
        {
            return Err(PackerError::PackValidation(format!(
                "built-in mime_id {id} out of range"
            )));
        }
        self.entries.insert(path, (mime, data));
        Ok(())
    }

    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    /// Serializes the `.velpak` archive with sorted index, UTF-8 string pool,
    /// 64-byte aligned data section, and 8-byte aligned entry payloads.
    pub fn build(self) -> Result<Vec<u8>, PackerError> {
        self.build_version(false)
    }

    pub fn build_v2(self) -> Result<Vec<u8>, PackerError> {
        self.build_version(true)
    }

    fn build_version(self, lazy: bool) -> Result<Vec<u8>, PackerError> {
        // `BTreeMap<String, _>` iterates in exact lexicographical UTF-8 byte order.
        let entry_count =
            u32::try_from(self.entries.len()).map_err(|_| PackerError::SizeOverflow {
                reason: "entry count exceeds u32::MAX",
            })?;
        let index_offset = PACK_HEADER_SIZE as u32;
        let strings_offset_usize = if lazy {
            v2::pool_start(entry_count)
        } else {
            v2::index_end(entry_count)
        }
        .ok_or(PackerError::SizeOverflow {
            reason: "string pool offset overflow",
        })?;

        let mut string_pool: Vec<u8> = Vec::new();
        let mut data_section: Vec<u8> = Vec::new();
        let mut index_entries: Vec<PackEntry> = Vec::with_capacity(self.entries.len());

        for (path, (mime, payload)) in &self.entries {
            let path_off =
                u32::try_from(string_pool.len()).map_err(|_| PackerError::SizeOverflow {
                    reason: "string pool exceeds u32::MAX",
                })?;
            let path_len = u16::try_from(path.len()).map_err(|_| PackerError::SizeOverflow {
                reason: "pack path exceeds u16::MAX bytes",
            })?;
            string_pool.extend_from_slice(path.as_bytes());

            let (mime_id, mime_off, mime_len) = match mime {
                MimeSpec::Builtin(id) => (*id, 0u32, 0u16),
                MimeSpec::Custom(custom) => {
                    let off = u32::try_from(string_pool.len()).map_err(|_| {
                        PackerError::SizeOverflow {
                            reason: "string pool exceeds u32::MAX",
                        }
                    })?;
                    let len =
                        u16::try_from(custom.len()).map_err(|_| PackerError::SizeOverflow {
                            reason: "custom MIME exceeds u16::MAX bytes",
                        })?;
                    string_pool.extend_from_slice(custom.as_bytes());
                    (MIME_CUSTOM, off, len)
                }
            };

            let aligned_data_off = align_up(data_section.len(), PACK_ENTRY_DATA_ALIGN).ok_or(
                PackerError::SizeOverflow {
                    reason: "data section offset overflow",
                },
            )?;
            data_section.resize(aligned_data_off, 0);
            let data_off =
                u32::try_from(data_section.len()).map_err(|_| PackerError::SizeOverflow {
                    reason: "data section exceeds u32::MAX",
                })?;
            let data_len = u32::try_from(payload.len()).map_err(|_| PackerError::SizeOverflow {
                reason: "entry payload exceeds u32::MAX",
            })?;
            data_section.extend_from_slice(payload);

            index_entries.push(PackEntry {
                path_hash: fnv1a_64(path.as_bytes()),
                path_off,
                path_len,
                mime_id,
                data_off,
                data_len,
                mime_off,
                mime_len,
                entry_flags: 0,
            });
        }

        let strings_end = strings_offset_usize.checked_add(string_pool.len()).ok_or(
            PackerError::SizeOverflow {
                reason: "string pool end overflow",
            },
        )?;
        let data_offset_usize =
            align_up(strings_end, PACK_DATA_ALIGN).ok_or(PackerError::SizeOverflow {
                reason: "data_offset alignment overflow",
            })?;
        if lazy {
            // Keep the data CRC valid when Authenticode aligns the trailer.
            let end = align_up(data_section.len(), PACK_ENTRY_DATA_ALIGN).ok_or(
                PackerError::SizeOverflow {
                    reason: "v2 payload alignment overflow",
                },
            )?;
            data_section.resize(end, 0);
        }
        let total_size =
            data_offset_usize
                .checked_add(data_section.len())
                .ok_or(PackerError::SizeOverflow {
                    reason: "pack total size exceeds usize::MAX",
                })?;
        // Ensure total pack size fits in `PackTrailer::pack_len` (u32).
        let _ = u32::try_from(total_size).map_err(|_| PackerError::SizeOverflow {
            reason: "pack total size exceeds 4 GiB (u32::MAX)",
        })?;

        let header = PackHeader {
            entry_count,
            index_offset,
            strings_offset: u32::try_from(strings_offset_usize).map_err(|_| {
                PackerError::SizeOverflow {
                    reason: "strings_offset exceeds u32::MAX",
                }
            })?,
            strings_len: u32::try_from(string_pool.len()).map_err(|_| {
                PackerError::SizeOverflow {
                    reason: "strings_len exceeds u32::MAX",
                }
            })?,
            data_offset: u32::try_from(data_offset_usize).map_err(|_| {
                PackerError::SizeOverflow {
                    reason: "data_offset exceeds u32::MAX",
                }
            })?,
        };

        let mut out = Vec::with_capacity(total_size);
        out.extend_from_slice(&header.encode());
        for entry in &index_entries {
            out.extend_from_slice(&entry.encode());
        }
        let crc_field = out.len();
        if lazy {
            out[..8].copy_from_slice(&v2::MAGIC);
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&crc32fast::hash(&data_section).to_le_bytes());
            for (_, payload) in self.entries.values() {
                out.extend_from_slice(
                    ring::digest::digest(&ring::digest::SHA256, payload).as_ref(),
                );
            }
        }
        out.extend_from_slice(&string_pool);
        out.resize(data_offset_usize, 0);
        if lazy {
            let crc = v2::metadata_crc(&out, crc_field);
            out[crc_field..crc_field + 4].copy_from_slice(&crc.to_le_bytes());
        }
        out.extend_from_slice(&data_section);
        Ok(out)
    }
}

fn align_up(value: usize, align: usize) -> Option<usize> {
    debug_assert!(align.is_power_of_two());
    let mask = align - 1;
    value.checked_add(mask).map(|v| v & !mask)
}
