// SPDX-License-Identifier: MIT
// The DER that keys are written in: `spki` and `pkcs8` around the numbers of an
// RSA key, the point or the scalar of an elliptic one, or an Ed25519 key.

type Bytes = Uint8Array<ArrayBuffer>;
const INTEGER = 0x02, BITS = 0x03, OCTETS = 0x04, NULL = 0x05, OID = 0x06, SEQUENCE = 0x30, PUBLIC = 0xa1;

const hex = (text: string): Bytes => Uint8Array.from(text.match(/../g) ?? [], pair => parseInt(pair, 16));
export type KeyKind = "RSA" | "P-256" | "P-384" | "Ed25519";
const ecPublicKey = hex("2a8648ce3d0201"), rsaEncryption = hex("2a864886f70d010101");
const curves = { "P-256": hex("2a8648ce3d030107"), "P-384": hex("2b81040022") } as const;
const ed25519 = hex("2b6570");

export function join(...parts: readonly ArrayLike<number>[]): Bytes {
  const whole = new Uint8Array(parts.reduce((length, part) => length + part.length, 0));
  let at = 0;
  for (const part of parts) {
    whole.set(part, at);
    at += part.length;
  }
  return whole;
}
export const sameBytes = (a: ArrayLike<number>, b: ArrayLike<number>): boolean => a.length === b.length && Array.from(a).every((byte, at) => byte === b[at]);

function write(tag: number, ...parts: readonly ArrayLike<number>[]): Bytes {
  const inside = join(...parts), length = [];
  for (let rest = inside.length; rest > 0; rest >>>= 8) length.unshift(rest & 0xff);
  return join([tag], inside.length < 0x80 ? [inside.length] : [0x80 | length.length, ...length], inside);
}

/** Reads values one after the other, and throws where there is another one than asked for. */
class Reader {
  #at = 0;
  constructor(readonly bytes: Bytes) {}
  get done(): boolean { return this.#at === this.bytes.length; }
  get tag(): number { return this.bytes[this.#at]; }
  read(tag: number): Bytes {
    const { bytes } = this;
    if (bytes[this.#at++] !== tag) throw new Error("another tag");
    let length = bytes[this.#at++];
    if (length > 0x80) {
      const count = length & 0x7f;
      length = 0;
      if (count > 3) throw new Error("too long");
      for (let i = 0; i < count; i++) length = length << 8 | bytes[this.#at++];
    } else if (length === 0x80) throw new Error("no length");
    const end = this.#at + length;
    if (!(end <= bytes.length)) throw new Error("cut off");
    const inside = bytes.slice(this.#at, end);
    this.#at = end;
    return inside;
  }
  inside(tag: number): Reader { return new Reader(this.read(tag)); }
}

const algorithm = (kind: KeyKind): Bytes => kind === "RSA" ? write(SEQUENCE, write(OID, rsaEncryption), write(NULL)) :
  kind === "Ed25519" ? write(SEQUENCE, write(OID, ed25519)) : write(SEQUENCE, write(OID, ecPublicKey), write(OID, curves[kind]));
function checkAlgorithm(reader: Reader, kind: KeyKind): void {
  const given = write(SEQUENCE, reader.read(SEQUENCE));
  // The parameters of an RSA key can be left out.
  if (!sameBytes(given, algorithm(kind)) && !(kind === "RSA" && sameBytes(given, write(SEQUENCE, write(OID, rsaEncryption))))) throw new Error("another algorithm");
}

/** A public key is the point of a curve, the bytes of an Ed25519 key or a PKCS#1 key. */
export const writePublic = (kind: KeyKind, key: Bytes): Bytes => write(SEQUENCE, algorithm(kind), write(BITS, [0], key));
export function readPublic(kind: KeyKind, der: Bytes): Bytes {
  const whole = new Reader(der), key = whole.inside(SEQUENCE);
  checkAlgorithm(key, kind);
  const bits = key.read(BITS);
  if (!whole.done || !key.done || bits[0] !== 0) throw new Error("not a public key");
  return bits.slice(1);
}

/** A private key is a scalar with its point, an Ed25519 seed or a PKCS#1 key. */
export function writePrivate(kind: KeyKind, key: Bytes, point: Bytes): Bytes {
  const inside = kind === "RSA" ? key : kind === "Ed25519" ? write(OCTETS, key) :
    write(SEQUENCE, write(INTEGER, [1]), write(OCTETS, key), write(PUBLIC, write(BITS, [0], point)));
  return write(SEQUENCE, write(INTEGER, [0]), algorithm(kind), write(OCTETS, inside));
}
export function readPrivate(kind: KeyKind, der: Bytes): { key: Bytes; point: Bytes | undefined } {
  const whole = new Reader(der), outer = whole.inside(SEQUENCE);
  if (outer.read(INTEGER).some(byte => byte > 1)) throw new Error("another version");
  checkAlgorithm(outer, kind);
  const inside = new Reader(outer.read(OCTETS));
  if (!whole.done) throw new Error("something after the key");
  if (kind === "RSA") return { key: inside.bytes, point: undefined };
  if (kind === "Ed25519") return { key: inside.read(OCTETS), point: undefined };
  const own = inside.inside(SEQUENCE);
  own.read(INTEGER);
  const key = own.read(OCTETS);
  let point: Bytes | undefined;
  while (!own.done) {
    if (own.tag === PUBLIC) point = own.inside(PUBLIC).read(BITS).slice(1);
    else own.read(own.tag);
  }
  return { key, point };
}

const integer = (bytes: Bytes): Bytes => {
  let from = 0;
  while (from < bytes.length - 1 && bytes[from] === 0) from++;
  const rest = bytes.slice(from);
  return write(INTEGER, rest[0] >= 0x80 ? [0] : [], rest);
};
const plain = (bytes: Bytes): Bytes => bytes.length > 1 && bytes[0] === 0 ? bytes.slice(1) : bytes;
/** The numbers of a PKCS#1 key, of which a private one has a version before them. */
export const writeNumbers = (numbers: readonly Bytes[], isPrivate: boolean): Bytes =>
  write(SEQUENCE, isPrivate ? write(INTEGER, [0]) : [], ...numbers.map(integer));
export function readNumbers(key: Bytes, isPrivate: boolean): Bytes[] {
  const reader = new Reader(key).inside(SEQUENCE), numbers = [];
  if (isPrivate && reader.read(INTEGER).some(byte => byte !== 0)) throw new Error("another version");
  while (!reader.done) numbers.push(plain(reader.read(INTEGER)));
  if (numbers.length !== (isPrivate ? 8 : 2)) throw new Error("not an RSA key");
  return numbers;
}
