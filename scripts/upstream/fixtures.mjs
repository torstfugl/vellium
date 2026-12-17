// SPDX-License-Identifier: MIT
// Renames the paths inside binary pack fixtures. Both names have seven letters, so no offset moves.
import { createHash } from "node:crypto";
import { crc32 } from "node:zlib";

const HEADER_SIZE = 32;
const ENTRY_SIZE = 32;
const TRAILER_SIZE = 32;

function fnv1a64(bytes) {
  let hash = 0xcbf29ce484222325n;
  for (const byte of bytes) hash = BigInt.asUintN(64, (hash ^ BigInt(byte)) * 0x100000001b3n);
  return hash;
}

function replaceName(bytes) {
  for (const [from, to] of [["oxreact", "vellium"], ["OXREACT", "VELLIUM"]]) {
    for (const encoding of ["latin1", "utf16le"]) {
      const name = Buffer.from(from, encoding);
      for (let at = bytes.indexOf(name); at !== -1; at = bytes.indexOf(name, at + 1)) bytes.write(to, at, encoding);
    }
  }
}

function rehashPaths(pack) {
  const count = pack.readUInt32LE(8);
  const strings = pack.readUInt32LE(16);
  for (let entry = HEADER_SIZE; entry < HEADER_SIZE + count * ENTRY_SIZE; entry += ENTRY_SIZE) {
    const start = strings + pack.readUInt32LE(entry + 8);
    pack.writeBigUInt64LE(fnv1a64(pack.subarray(start, start + pack.readUInt16LE(entry + 12))), entry);
  }
}

/** Version 2 keeps two CRCs and a digest of every entry between its index and its strings. */
function rewriteChecksums(pack) {
  if (pack[5] !== 2) return;
  const count = pack.readUInt32LE(8);
  const metadataEnd = pack.readUInt32LE(24);
  const table = HEADER_SIZE + count * ENTRY_SIZE;
  for (let index = 0; index < count; index++) {
    const entry = HEADER_SIZE + index * ENTRY_SIZE;
    const start = metadataEnd + pack.readUInt32LE(entry + 16);
    const payload = pack.subarray(start, start + pack.readUInt32LE(entry + 20));
    createHash("sha256").update(payload).digest().copy(pack, table + 8 + index * 32);
  }
  pack.writeUInt32LE(crc32(pack.subarray(metadataEnd)), table + 4);
  pack.writeUInt32LE(crc32(pack.subarray(table + 4, metadataEnd), crc32(pack.subarray(0, table))), table);
}

/** Returns the renamed bytes, or null when the file holds no pack with the old name. */
export function renameFixture(path, source) {
  const appended = path.endsWith(".appended.bin");
  if (!appended && !path.endsWith(".velpak")) return null;
  const bytes = Buffer.from(source);
  replaceName(bytes);
  if (bytes.equals(source)) return null;
  if (!appended) {
    rehashPaths(bytes);
    rewriteChecksums(bytes);
    return bytes;
  }
  const trailer = bytes.subarray(-TRAILER_SIZE);
  const start = Number(trailer.readBigUInt64LE(16));
  const pack = bytes.subarray(start, start + trailer.readUInt32LE(24));
  rehashPaths(pack);
  rewriteChecksums(pack);
  trailer.writeUInt32LE(crc32(pack), 28);
  return bytes;
}
