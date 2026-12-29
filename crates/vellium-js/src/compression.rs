// SPDX-License-Identifier: MIT

//! The compressors and decompressors behind `CompressionStream` and
//! `DecompressionStream`.

use std::{collections::HashMap, io::Write};

use flate2::{
    Compression, Decompress, FlushDecompress, Status,
    write::{DeflateEncoder, GzDecoder, GzEncoder, ZlibEncoder},
};
use v8::{Function, FunctionCallbackArguments, Local, Object, PinScope, ReturnValue};

use crate::{
    bindings::{set, string, throw, unsigned},
    context_slots::ContextSlots,
    network::{bytes, bytes_value},
};

const INVALID: &str = "The compressed data was not valid.";
const TRUNCATED: &str = "Compressed input was truncated.";
const JUNK: &str = "Junk found after end of compressed data.";

#[derive(Default)]
struct Codecs {
    next: u32,
    open: HashMap<u32, Codec>,
}

enum Codec {
    Gzip(GzEncoder<Vec<u8>>),
    Zlib(ZlibEncoder<Vec<u8>>),
    Raw(DeflateEncoder<Vec<u8>>),
    Gunzip(GzDecoder<Vec<u8>>),
    Inflate { state: Decompress, ended: bool },
}

impl Codec {
    fn new(format: &str, decompress: bool) -> Option<Self> {
        let level = Compression::default();
        Some(match (format, decompress) {
            ("gzip", false) => Self::Gzip(GzEncoder::new(Vec::new(), level)),
            ("deflate", false) => Self::Zlib(ZlibEncoder::new(Vec::new(), level)),
            ("deflate-raw", false) => Self::Raw(DeflateEncoder::new(Vec::new(), level)),
            ("gzip", true) => Self::Gunzip(GzDecoder::new(Vec::new())),
            ("deflate" | "deflate-raw", true) => Self::Inflate {
                state: Decompress::new(format == "deflate"),
                ended: false,
            },
            _ => return None,
        })
    }

    /// Takes more input, or the end of it, and gives what comes out.
    fn run(&mut self, input: &[u8], end: bool) -> Result<Vec<u8>, &'static str> {
        macro_rules! compress {
            ($encoder:ident) => {{
                let result = if end {
                    $encoder.try_finish()
                } else {
                    $encoder.write_all(input)
                };
                result.map_err(|_| INVALID)?;
                Ok(std::mem::take($encoder.get_mut()))
            }};
        }
        match self {
            Self::Gzip(encoder) => compress!(encoder),
            Self::Zlib(encoder) => compress!(encoder),
            Self::Raw(encoder) => compress!(encoder),
            Self::Gunzip(decoder) => {
                if end {
                    decoder.try_finish().map_err(|_| TRUNCATED)?;
                } else {
                    let mut input = input;
                    while !input.is_empty() {
                        match decoder.write(input) {
                            Ok(0) => return Err(JUNK),
                            Ok(taken) => input = &input[taken..],
                            Err(_) => return Err(INVALID),
                        }
                    }
                    decoder.flush().map_err(|_| INVALID)?;
                }
                Ok(std::mem::take(decoder.get_mut()))
            }
            Self::Inflate { state, ended } => {
                if end {
                    return ended.then(Vec::new).ok_or(TRUNCATED);
                }
                let mut output = Vec::new();
                inflate(state, ended, input, &mut output)?;
                Ok(output)
            }
        }
    }
}

fn inflate(
    state: &mut Decompress,
    ended: &mut bool,
    mut input: &[u8],
    output: &mut Vec<u8>,
) -> Result<(), &'static str> {
    if input.is_empty() {
        return Ok(());
    }
    loop {
        if *ended {
            return if input.is_empty() { Ok(()) } else { Err(JUNK) };
        }
        if output.len() == output.capacity() {
            output.reserve(input.len().max(32 * 1024));
        }
        let before = state.total_in();
        let status = state
            .decompress_vec(input, output, FlushDecompress::None)
            .map_err(|_| INVALID)?;
        input = &input[(state.total_in() - before) as usize..];
        *ended = status == Status::StreamEnd;
        // Output that found no room is still in the state.
        if !*ended && input.is_empty() && output.len() < output.capacity() {
            return Ok(());
        }
    }
}

pub(crate) fn install(scope: &mut PinScope<'_, '_>, host: Local<'_, Object>) -> Option<()> {
    scope.set_context_slot(Codecs::default());
    for (name, callback) in [
        ("codecOpen", Function::new(scope, codec_open)),
        ("codecRun", Function::new(scope, codec_run)),
        ("codecClose", Function::new(scope, codec_close)),
    ] {
        set(scope, host, name, callback?.into())?;
    }
    Some(())
}

fn codecs<'a>(scope: &'a mut PinScope<'_, '_>) -> &'a mut Codecs {
    scope
        .context_slot_mut()
        .expect("compression bindings installed")
}

fn codec_open(
    scope: &mut PinScope<'_, '_>,
    args: FunctionCallbackArguments<'_>,
    mut result: ReturnValue<'_>,
) {
    let format = string(scope, args.get(0)).unwrap_or_default();
    let Some(codec) = Codec::new(&format, args.get(1).is_true()) else {
        throw(scope, "unsupported compression format", false);
        return;
    };
    let codecs = codecs(scope);
    codecs.next = codecs.next.wrapping_add(1).max(1);
    let id = codecs.next;
    codecs.open.insert(id, codec);
    result.set(v8::Integer::new_from_unsigned(scope, id).into());
}

fn codec_run(
    scope: &mut PinScope<'_, '_>,
    args: FunctionCallbackArguments<'_>,
    mut result: ReturnValue<'_>,
) {
    let (Some(id), Some(input)) = (unsigned(args.get(0)), bytes(args.get(1))) else {
        throw(scope, "invalid compression arguments", false);
        return;
    };
    let end = args.get(2).is_true();
    let codecs = codecs(scope);
    let output = match codecs.open.get_mut(&id) {
        Some(codec) => codec.run(&input, end),
        None => Err("the stream has ended"),
    };
    if end || output.is_err() {
        codecs.open.remove(&id);
    }
    match output {
        Ok(output) => {
            if let Some(output) = bytes_value(scope, output) {
                result.set(output);
            }
        }
        Err(error) => throw(scope, error, false),
    }
}

fn codec_close(
    scope: &mut PinScope<'_, '_>,
    args: FunctionCallbackArguments<'_>,
    _: ReturnValue<'_>,
) {
    if let Some(id) = unsigned(args.get(0)) {
        codecs(scope).open.remove(&id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FORMATS: [&str; 3] = ["gzip", "deflate", "deflate-raw"];

    fn through(
        format: &str,
        decompress: bool,
        input: &[u8],
        size: usize,
    ) -> Result<Vec<u8>, &'static str> {
        let mut codec = Codec::new(format, decompress).unwrap();
        let mut output = Vec::new();
        for chunk in input.chunks(size) {
            output.extend(codec.run(chunk, false)?);
        }
        output.extend(codec.run(&[], true)?);
        Ok(output)
    }

    #[test]
    fn chunks_of_any_size_come_back() {
        let text = b"many of the same words, many of the same words. ".repeat(5000);
        let mut noise = 1u32;
        let noise: Vec<u8> = std::iter::repeat_with(|| {
            noise = noise.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (noise >> 16) as u8
        })
        .take(200_000)
        .collect();
        for format in FORMATS {
            for data in [&text[..], &noise, b"a", b""] {
                for size in [1000, 70_000, 1 << 20] {
                    let small = through(format, false, data, size).unwrap();
                    for size in [1, 7, 1 << 20] {
                        assert_eq!(through(format, true, &small, size).unwrap(), data);
                    }
                }
            }
        }
    }

    #[test]
    fn a_copy_from_before_the_start_is_refused() {
        // Three bytes from one back, and the end.
        let copy = [3, 2, 0];
        let gzip = [&[0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 3][..], &copy, &[0; 8]].concat();
        let zlib = [&[0x78, 0x9c][..], &copy, &[0; 4]].concat();
        for (format, data) in [
            ("gzip", &gzip[..]),
            ("deflate", &zlib),
            ("deflate-raw", &copy),
        ] {
            for size in [1, 100] {
                assert_eq!(through(format, true, data, size), Err(INVALID), "{format}");
            }
        }
    }

    #[test]
    fn data_that_is_cut_short_followed_by_more_or_wrong_is_refused() {
        for format in FORMATS {
            let small = through(format, false, b"some text", 100).unwrap();
            for size in [1, 100] {
                for end in 0..small.len() {
                    let cut = through(format, true, &small[..end], size);
                    assert_eq!(cut, Err(TRUNCATED), "{format} {end}");
                }
                let more = [&small[..], &[0]].concat();
                assert_eq!(through(format, true, &more, size), Err(JUNK), "{format}");
                assert_eq!(
                    through(format, true, b"plain text", size),
                    Err(INVALID),
                    "{format}"
                );
            }
        }
    }
}
