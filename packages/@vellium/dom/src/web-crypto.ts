// SPDX-License-Identifier: MIT

import { join, readNumbers, readPrivate, readPublic, sameBytes, writeNumbers, writePrivate, writePublic } from "./der.js";
import type { KeyKind } from "./der.js";
import { DOMException } from "./events.js";
import { webInterfaces } from "./interfaces.js";

type Bytes = Uint8Array<ArrayBuffer>;
type Source = ArrayBuffer | ArrayBufferView;
type Usage = "encrypt" | "decrypt" | "sign" | "verify" | "deriveKey" | "deriveBits" | "wrapKey" | "unwrapKey";
type Hash = "SHA-1" | "SHA-256" | "SHA-384" | "SHA-512";
type Curve = "P-256" | "P-384";
type Name = "AES-GCM" | "HMAC" | "RSASSA-PKCS1-v1_5" | "RSA-PSS" | "ECDSA" | "Ed25519" | "HKDF" | "PBKDF2";
/** What a page passes. Each algorithm reads its own members. */
type Params = {
  name: string; hash?: Params | string; length?: number; namedCurve?: string; saltLength?: number; iv?: Source; additionalData?: Source;
  tagLength?: number; salt?: Source; info?: Source; iterations?: number;
};
type Jwk = Partial<Record<"kty" | "alg" | "use" | "k" | "n" | "e" | "d" | "p" | "q" | "dp" | "dq" | "qi" | "crv" | "x" | "y", string>> & { ext?: boolean; key_ops?: string[] };
type KeyType = "secret" | "public" | "private";
type State = { id: number; type: KeyType; extractable: boolean; algorithm: Record<string, unknown> & { name: Name }; usages: Usage[]; };
type Host = {
  randomBytes(size: number): Bytes;
  randomUUID(): string;
  base64Encode(bytes: Uint8Array, url: boolean): string;
  base64Decode(text: string, url: boolean): Bytes | null;
  utf8Encode(text: string): Bytes;
  utf8Decode(bytes: Uint8Array): string;
  cryptoDigest(name: Hash, data: Uint8Array): Bytes;
  /** Keeps a key. Its usages are bits in the order of `usages`. */
  cryptoImportKey(data: Uint8Array, extractable: boolean, usages: number): number;
  cryptoExportKey(key: number): Bytes;
  cryptoForgetKey(key: number): void;
  cryptoAesGcm(key: number, iv: Uint8Array, aad: Uint8Array, data: Uint8Array, usage: number): Bytes | null;
  /** `scheme` names the algorithm with its hash and curve. */
  cryptoSign(key: number, scheme: string, data: Uint8Array): Bytes | null;
  cryptoVerify(key: number, scheme: string, signature: Uint8Array, data: Uint8Array): boolean;
  cryptoDerive(key: number, scheme: string, salt: Uint8Array, info: Uint8Array, iterations: number, length: number, usage: number): Bytes | null;
  /** The public part of a private key or a new one, or null for a bad key. */
  cryptoPublicKey(kind: KeyKind, key: Uint8Array): Bytes | null;
  cryptoGenerateKey(kind: KeyKind): Bytes | null;
};

const usages: readonly Usage[] = ["encrypt", "decrypt", "sign", "verify", "deriveKey", "deriveBits", "wrapKey", "unwrapKey"];
const bit = (usage: Usage): number => 1 << usages.indexOf(usage);
const hashes: readonly string[] = ["SHA-1", "SHA-256", "SHA-384", "SHA-512"];
/** The names in the case that keys report, with the usages of secret, public and private keys. */
const algorithms: Readonly<Record<Name, Partial<Record<KeyType, readonly Usage[]>>>> = {
  "AES-GCM": { secret: ["encrypt", "decrypt", "wrapKey", "unwrapKey"] },
  HMAC: { secret: ["sign", "verify"] },
  "RSASSA-PKCS1-v1_5": { public: ["verify"], private: ["sign"] },
  "RSA-PSS": { public: ["verify"], private: ["sign"] },
  ECDSA: { public: ["verify"], private: ["sign"] },
  Ed25519: { public: ["verify"], private: ["sign"] },
  HKDF: { secret: ["deriveKey", "deriveBits"] },
  PBKDF2: { secret: ["deriveKey", "deriveBits"] },
};
const curves: Record<Curve, { size: number; prime: bigint; b: bigint; hash: Hash; alg: string }> = {
  "P-256": {
    size: 32, prime: 2n ** 256n - 2n ** 224n + 2n ** 192n + 2n ** 96n - 1n, hash: "SHA-256", alg: "ES256",
    b: 0x5ac635d8aa3a93e7b3ebbd55769886bc651d06b0cc53b0f63bce3c3e27d2604bn,
  },
  "P-384": {
    size: 48, prime: 2n ** 384n - 2n ** 128n - 2n ** 96n + 2n ** 32n - 1n, hash: "SHA-384", alg: "ES384",
    b: 0xb3312fa7e23ee7e4988e056be3f82d19181d9c6efe8141120314088f5013875ac656398d8a2ed19d2a85c8edd3ec2aefn,
  },
};
const rsaNumbers = ["n", "e", "d", "p", "q", "dp", "dq", "qi"] as const;

const fail = (name: string, message: string) => new DOMException(message, name);
const unsupported = (what = "Unrecognized name.") => fail("NotSupportedError", what);

export function bufferBytes(data: Source): Uint8Array<ArrayBufferLike> {
  if (data instanceof ArrayBuffer) return new Uint8Array(data);
  if (ArrayBuffer.isView(data) && data.buffer instanceof ArrayBuffer) {
    return new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
  }
  throw new TypeError("Expected an ArrayBuffer or view");
}
/** A copy, which a page cannot change while it is used. */
const copied = (data: Source): Bytes => new Uint8Array(bufferBytes(data));

const nameOf = (algorithm: string | Params): string => String(typeof algorithm === "string" ? algorithm : algorithm?.name).toUpperCase();
function normalized(algorithm: string | Params): Params & { name: Name } {
  const upper = nameOf(algorithm), name = (Object.keys(algorithms) as Name[]).find(name => name.toUpperCase() === upper);
  if (name === undefined) throw unsupported();
  return { ...typeof algorithm === "string" ? {} : algorithm, name };
}
function hashOf(params: Params): Hash {
  if (params.hash === undefined) throw new TypeError("Algorithm: hash: Missing or not an AlgorithmIdentifier");
  return digestName(params.hash);
}
function digestName(algorithm: string | Params): Hash {
  const name = nameOf(algorithm);
  if (!hashes.includes(name)) throw unsupported("Algorithm: Unrecognized name");
  return name as Hash;
}
function curveOf(params: Params): Curve {
  if (params.namedCurve === undefined) throw new TypeError("EcKeyImportParams: namedCurve: Missing");
  if (!Object.hasOwn(curves, params.namedCurve)) throw unsupported("Unsupported named curve");
  return params.namedCurve as Curve;
}
/** The curve of a public key and whether its point is on it. */
function isPoint(curve: Curve, point: Bytes): boolean {
  const { size, prime, b } = curves[curve];
  if (point.length !== 2 * size + 1 || point[0] !== 4) return false;
  const number = (bytes: Bytes) => BigInt("0x" + Array.from(bytes, byte => byte.toString(16).padStart(2, "0")).join(""));
  const x = number(point.slice(1, size + 1)), y = number(point.slice(size + 1));
  return x < prime && y < prime && (y * y - (x * x * x - 3n * x + b)) % prime === 0n;
}

function checkFormat(format: string): void {
  if (!["raw", "spki", "pkcs8", "jwk"].includes(format)) throw new TypeError(`The provided value '${format}' is not a valid enum value of type KeyFormat.`);
}

export function installCrypto(global: Record<PropertyKey, unknown>, host: Host): void {
  const secret = Symbol("crypto constructor");
  const keys = new WeakMap<CryptoKey, State>();
  const reap = new FinalizationRegistry<number>(id => host.cryptoForgetKey(id));

  class CryptoKey {
    constructor(token: typeof secret) { if (token !== secret) throw new TypeError("Illegal constructor"); }
    get type(): KeyType { return keys.get(this)!.type; }
    get extractable(): boolean { return keys.get(this)!.extractable; }
    get algorithm(): object { return keys.get(this)!.algorithm; }
    get usages(): Usage[] { return [...keys.get(this)!.usages]; }
  }
  webInterfaces(CryptoKey);

  function keep(data: Uint8Array, type: KeyType, algorithm: State["algorithm"], extractable: boolean, given: readonly Usage[]): CryptoKey {
    const key = new CryptoKey(secret), id = host.cryptoImportKey(data, extractable, given.reduce((all, usage) => all | bit(usage), 0));
    keys.set(key, { id, type, extractable, algorithm, usages: usages.filter(usage => given.includes(usage)) });
    reap.register(key, id);
    return key;
  }
  function stateOf(key: CryptoKey, name?: Name, usage?: Usage): State {
    const state = keys.get(key);
    if (state === undefined) throw new TypeError("parameter 2 is not of type 'CryptoKey'.");
    if (name !== undefined && state.algorithm.name !== name) throw fail("InvalidAccessError", "key.algorithm does not match that of operation");
    if (usage !== undefined && !state.usages.includes(usage)) throw fail("InvalidAccessError", "key.usages does not permit this operation");
    return state;
  }
  function checkedUsages(given: Iterable<string>, name: Name, type: KeyType, needsOne = type !== "public"): Usage[] {
    const values = Array.from(given, String), allowed = algorithms[name][type] ?? [];
    const unknown = values.find(value => !(usages as readonly string[]).includes(value));
    if (unknown !== undefined) throw new TypeError(`The provided value '${unknown}' is not a valid enum value of type KeyUsage.`);
    if (values.some(value => !(allowed as readonly string[]).includes(value))) throw fail("SyntaxError", "Cannot create a key using the specified key usages.");
    if (needsOne && values.length === 0) throw fail("SyntaxError", "Usages cannot be empty when creating a key.");
    return values as Usage[];
  }

  /** What signs and verifies with a key, by the name that the host has for it. */
  function schemeOf(params: Params & { name: Name }, state: State): string {
    const { name } = params, { algorithm } = state;
    if (name === "ECDSA") {
      const curve = algorithm.namedCurve as Curve, hash = hashOf(params);
      if (hash !== curves[curve].hash) throw unsupported(`${curve} is only supported with ${curves[curve].hash}`);
      return curve;
    }
    if (name === "Ed25519") return name;
    const hash = (algorithm.hash as { name: Hash }).name;
    if (name === "RSA-PSS" && Number(params.saltLength) !== Number(hash.slice(4)) / 8) throw unsupported("The salt of RSA-PSS has to be as long as the hash");
    return `${name} ${hash}`;
  }
  function crypt(params: Params, key: CryptoKey, data: Uint8Array, usage: "encrypt" | "decrypt" | "wrapKey" | "unwrapKey"): ArrayBuffer {
    const { name } = normalized(params);
    if (name !== "AES-GCM") throw unsupported();
    const { id } = stateOf(key, name, usage);
    if (params.iv === undefined) throw new TypeError("AesGcmParams: iv: Missing or not a BufferSource");
    const iv = bufferBytes(params.iv), aad = params.additionalData === undefined ? new Uint8Array() : bufferBytes(params.additionalData);
    if (iv.byteLength !== 12 || params.tagLength !== undefined && Number(params.tagLength) !== 128) {
      throw fail("OperationError", "AES-GCM requires a 96-bit IV and 128-bit tag");
    }
    const output = host.cryptoAesGcm(id, iv, aad, data, bit(usage));
    if (output === null) throw fail("OperationError", "");
    return output.buffer;
  }
  function derive(params: Params, key: CryptoKey, bits: number, usage: Usage): Bytes {
    const { name } = normalized(params);
    if (name !== "HKDF" && name !== "PBKDF2") throw unsupported();
    const { id } = stateOf(key, name, usage), hash = hashOf(params);
    if (params.salt === undefined) throw new TypeError(`${name}Params: salt: Missing or not a BufferSource`);
    if (name === "HKDF" && params.info === undefined) throw new TypeError("HkdfParams: info: Missing or not a BufferSource");
    const iterations = name === "PBKDF2" ? Number(params.iterations) : 0;
    if (name === "PBKDF2" && !(iterations > 0 && iterations <= 0xffff_ffff)) throw fail("OperationError", "PBKDF2 requires iterations > 0");
    if (bits % 8 !== 0) throw fail("OperationError", "The length provided is not a multiple of 8 bits.");
    const info = params.info === undefined ? new Uint8Array() : bufferBytes(params.info);
    const output = host.cryptoDerive(id, `${name} ${hash}`, bufferBytes(params.salt), info, iterations, bits / 8, bit(usage));
    if (output === null) throw fail("OperationError", "The length provided is too large.");
    return output;
  }

  const hmacLength = (hash: Hash) => hash === "SHA-1" || hash === "SHA-256" ? 512 : 1024;
  /** The length that a derived key or a new one has, in bits. */
  function secretLength(params: Params & { name: Name }): number {
    if (params.name === "HMAC") {
      const length = params.length === undefined ? hmacLength(hashOf(params)) : Number(params.length);
      if (length === 0) throw fail("OperationError", "HMAC key length must not be zero");
      if (length % 8 !== 0) throw unsupported("HMAC key length must be a multiple of 8 bits");
      return length;
    }
    if (params.name !== "AES-GCM") throw unsupported();
    const length = Number(params.length);
    if (length === 192) throw unsupported("192-bit AES keys are not supported");
    if (length !== 128 && length !== 256) throw fail("OperationError", "AES key length must be 128, 192, or 256 bits");
    return length;
  }

  const decoded = (jwk: Jwk, member: keyof Jwk): Bytes => {
    const value = jwk[member];
    if (typeof value !== "string") throw fail("DataError", `The required JWK member "${member}" was missing`);
    const bytes = host.base64Decode(value, true);
    if (bytes === null) throw fail("DataError", `The JWK member "${member}" could not be base64url decoded`);
    return bytes;
  };
  const encoded = (bytes: Uint8Array): string => host.base64Encode(bytes, true);
  function checkJwk(jwk: Jwk, kty: string, use: "enc" | "sig", alg: string | undefined, extractable: boolean, given: readonly Usage[]): void {
    if (typeof jwk !== "object" || jwk === null) throw new TypeError("Key data must be an object for JWK import");
    if (jwk.kty === undefined) throw fail("DataError", 'The required JWK member "kty" was missing');
    if (jwk.kty !== kty) throw fail("DataError", `The JWK "kty" member was not "${kty}"`);
    if (jwk.ext === false && extractable) throw fail("DataError", 'The "ext" member of the JWK dictionary is inconsistent with what that specified by the Web Crypto call');
    if (alg !== undefined && jwk.alg !== undefined && jwk.alg !== alg) throw fail("DataError", 'The JWK "alg" member was inconsistent with that specified by the Web Crypto call');
    if (jwk.use !== undefined && jwk.use !== use) throw fail("DataError", 'The JWK "use" member was inconsistent with that specified by the Web Crypto call.');
    const operations = jwk.key_ops;
    if (operations !== undefined && (!Array.isArray(operations) || new Set(operations).size !== operations.length || !given.every(usage => operations.includes(usage)))) {
      throw fail("DataError", 'The JWK "key_ops" member was inconsistent with that specified by the Web Crypto call.');
    }
  }
  function jwkAlgorithm({ algorithm }: State): string | undefined {
    const hash = (algorithm.hash as { name: Hash } | undefined)?.name, bits = hash === "SHA-1" ? "1" : hash?.slice(4);
    switch (algorithm.name) {
      case "AES-GCM": return `A${algorithm.length}GCM`;
      case "HMAC": return `HS${bits}`;
      case "RSASSA-PKCS1-v1_5": return `RS${bits}`;
      case "RSA-PSS": return `PS${bits}`;
      case "Ed25519": return "Ed25519";
      default: return undefined;
    }
  }

  function importSecret(format: string, data: Jwk | Source, params: Params & { name: Name }, extractable: boolean, given: Usage[]): CryptoKey {
    const { name } = params, isDerived = name === "HKDF" || name === "PBKDF2";
    if (isDerived && extractable) throw fail("SyntaxError", "KDF keys must set extractable=false");
    if (format !== "raw" && (format !== "jwk" || isDerived)) throw unsupported("Unsupported import key format for algorithm");
    const hash = name === "HMAC" ? hashOf(params) : undefined;
    let bytes: Uint8Array;
    if (format === "raw") bytes = copied(data as Source);
    else {
      const jwk = data as Jwk;
      checkJwk(jwk, "oct", name === "HMAC" ? "sig" : "enc", hash && `HS${hash === "SHA-1" ? "1" : hash.slice(4)}`, extractable, given);
      bytes = decoded(jwk, "k");
      if (name === "AES-GCM" && jwk.alg !== undefined && jwk.alg !== `A${bytes.length * 8}GCM`) throw fail("DataError", 'The JWK "alg" member was inconsistent with that specified by the Web Crypto call');
    }
    const length = bytes.length * 8;
    if (isDerived) return keep(bytes, "secret", { name }, false, given);
    if (name === "HMAC") {
      if (length === 0) throw fail("DataError", "HMAC key data must not be empty");
      if (params.length !== undefined && Number(params.length) !== length) throw fail("DataError", "The optional HMAC key length must be shorter than the key data, and by no more than 7 bits.");
      return keep(bytes, "secret", { name, hash: { name: hash }, length }, extractable, given);
    }
    if (length === 192) throw unsupported("192-bit AES keys are not supported");
    if (length !== 128 && length !== 256) throw fail("DataError", "AES key data must be 128 or 256 bits");
    return keep(bytes, "secret", { name, length }, extractable, given);
  }

  /** The bytes that the host has for a key: PKCS#1, a point, or a scalar or seed with its public part. */
  function importPair(format: string, data: Jwk | Source, params: Params & { name: Name }, extractable: boolean, all: Iterable<string>): CryptoKey {
    const { name } = params, isRsa = name.startsWith("RSA"), jwk = format === "jwk" ? data as Jwk : undefined;
    const kind: KeyKind = isRsa ? "RSA" : name === "ECDSA" ? curveOf(params) : "Ed25519", hash = isRsa ? hashOf(params) : undefined;
    const type: KeyType = format === "pkcs8" || typeof jwk?.d === "string" ? "private" : "public", asked = Array.from(all, String);
    // What a JWK says of itself counts before what its kind of key can do.
    const given = jwk === undefined ? checkedUsages(asked, name, type) : asked as Usage[];
    if (!["jwk", "spki", "pkcs8"].includes(format) && !(format === "raw" && !isRsa)) throw unsupported("Unsupported import key format for algorithm");
    let bytes: Bytes, point: Bytes | undefined;
    if (jwk !== undefined) {
      const alg = isRsa ? `${name === "RSA-PSS" ? "PS" : "RS"}${hash === "SHA-1" ? "1" : hash!.slice(4)}` : undefined;
      checkJwk(jwk, isRsa ? "RSA" : kind === "Ed25519" ? "OKP" : "EC", "sig", alg, extractable, given);
      checkedUsages(asked, name, type);
      if (isRsa) bytes = writeNumbers((type === "private" ? rsaNumbers : rsaNumbers.slice(0, 2)).map(member => decoded(jwk, member)), type === "private");
      else {
        if (jwk.crv !== kind) throw fail("DataError", `The JWK "crv" member was not "${kind}"`);
        point = kind === "Ed25519" ? decoded(jwk, "x") : join([4], decoded(jwk, "x"), decoded(jwk, "y"));
        bytes = type === "private" ? decoded(jwk, "d") : point;
      }
    } else {
      const der = copied(data as Source);
      try {
        if (format === "raw") bytes = der;
        else if (format === "spki") bytes = readPublic(kind, der);
        else ({ key: bytes, point } = readPrivate(kind, der));
      } catch { throw fail("DataError", ""); }
    }
    if (kind === "RSA") {
      let modulus: Bytes, publicExponent: Bytes;
      try { [modulus, publicExponent] = readNumbers(bytes, type === "private"); }
      catch { throw fail("DataError", ""); }
      if (type === "private" && host.cryptoPublicKey(kind, bytes) === null) throw fail("DataError", "");
      const modulusLength = modulus.length * 8 - Math.clz32(modulus[0]) + 24;
      return keep(bytes, type, { name, modulusLength, publicExponent, hash: { name: hash } }, extractable, given);
    }
    const isWhole = (key: Bytes) => kind === "Ed25519" ? key.length === 32 : isPoint(kind, key);
    if (type === "private") {
      if (kind === "Ed25519") point ??= host.cryptoPublicKey(kind, bytes) ?? undefined;
      if (point === undefined) throw unsupported("A private key has to come with its public part");
      if (!isWhole(point)) throw fail("DataError", "");
      bytes = join(bytes, point);
      const known = host.cryptoPublicKey(kind, bytes);
      if (known === null || !sameBytes(known, point)) throw fail("DataError", "");
    } else if (!isWhole(bytes)) throw fail("DataError", "");
    return keep(bytes, type, kind === "Ed25519" ? { name } : { name, namedCurve: kind }, extractable, given);
  }

  function exportData(format: string, state: State): Jwk | ArrayBuffer {
    const { type, algorithm, usages: key_ops } = state, { name } = algorithm;
    const kind: KeyKind = name.startsWith("RSA") ? "RSA" : name === "ECDSA" ? algorithm.namedCurve as Curve : "Ed25519";
    checkFormat(format);
    const wanted = { raw: type === "secret" || type === "public" && kind !== "RSA", spki: type === "public", pkcs8: type === "private", jwk: true };
    if (!wanted[format as keyof typeof wanted]) {
      throw type === "secret" || format === "raw" && kind === "RSA" ? unsupported("Unsupported export key format") : fail("InvalidAccessError", `The key is not of the expected type`);
    }
    const bytes = host.cryptoExportKey(state.id);
    if (format === "raw") return bytes.buffer;
    const size = kind === "RSA" ? bytes.length : kind === "Ed25519" ? 32 : curves[kind].size;
    const own = type === "private" ? bytes.slice(0, size) : bytes, point = type === "private" ? bytes.slice(size) : bytes;
    if (format === "spki") return writePublic(kind, own).buffer;
    if (format === "pkcs8") return writePrivate(kind, own, point).buffer;
    const alg = jwkAlgorithm(state), jwk: Jwk = { key_ops, ext: true, ...alg === undefined ? {} : { alg } };
    if (type === "secret") return { ...jwk, kty: "oct", k: encoded(bytes) };
    if (kind === "RSA") {
      const numbers = readNumbers(bytes, type === "private");
      return { ...jwk, kty: "RSA", ...Object.fromEntries(numbers.map((number, at) => [rsaNumbers[at], encoded(number)])) };
    }
    const secretPart = type === "private" ? { d: encoded(own) } : {};
    if (kind === "Ed25519") return { ...jwk, kty: "OKP", crv: kind, x: encoded(point), ...secretPart };
    return { ...jwk, kty: "EC", crv: kind, x: encoded(point.slice(1, 1 + size)), y: encoded(point.slice(1 + size)), ...secretPart };
  }

  class SubtleCrypto {
    constructor(token: typeof secret) { if (token !== secret) throw new TypeError("Illegal constructor"); }
    async digest(algorithm: string | Params, data: Source): Promise<ArrayBuffer> {
      return host.cryptoDigest(digestName(algorithm), bufferBytes(data)).buffer;
    }
    async generateKey(algorithm: string | Params, extractable: boolean, keyUsages: Iterable<string>): Promise<CryptoKey | { privateKey: CryptoKey; publicKey: CryptoKey }> {
      const params = normalized(algorithm), { name } = params;
      extractable = Boolean(extractable);
      if (algorithms[name].secret !== undefined) {
        const length = secretLength(params), given = checkedUsages(keyUsages, name, "secret");
        const own = name === "HMAC" ? { name, hash: { name: hashOf(params) }, length } : { name, length };
        return keep(host.randomBytes(length / 8), "secret", own, extractable, given);
      }
      if (name !== "ECDSA" && name !== "Ed25519") throw unsupported("RSA keys can be imported and not generated");
      const kind = name === "ECDSA" ? curveOf(params) : name, all = Array.from(keyUsages, String);
      checkedUsages(all.filter(usage => usage !== "verify"), name, "private");
      const bytes = host.cryptoGenerateKey(kind);
      if (bytes === null) throw fail("OperationError", "");
      const own = name === "ECDSA" ? { name, namedCurve: kind } : { name };
      const point = host.cryptoPublicKey(kind, bytes)!;
      return {
        privateKey: keep(bytes, "private", own, extractable, ["sign"]),
        publicKey: keep(point, "public", own, true, all.includes("verify") ? ["verify"] : []),
      };
    }
    async importKey(format: string, data: Jwk | Source, algorithm: string | Params, extractable: boolean, keyUsages: Iterable<string>): Promise<CryptoKey> {
      const params = normalized(algorithm), { name } = params;
      extractable = Boolean(extractable);
      checkFormat(String(format));
      return algorithms[name].secret !== undefined
        ? importSecret(String(format), data, params, extractable, checkedUsages(keyUsages, name, "secret"))
        : importPair(String(format), data, params, extractable, keyUsages);
    }
    async exportKey(format: string, key: CryptoKey): Promise<Jwk | ArrayBuffer> {
      const state = stateOf(key);
      if (!state.extractable) throw fail("InvalidAccessError", "key is not extractable");
      return exportData(String(format), state);
    }
    async encrypt(algorithm: Params, key: CryptoKey, data: Source): Promise<ArrayBuffer> { return crypt(algorithm, key, bufferBytes(data), "encrypt"); }
    async decrypt(algorithm: Params, key: CryptoKey, data: Source): Promise<ArrayBuffer> { return crypt(algorithm, key, bufferBytes(data), "decrypt"); }
    async sign(algorithm: string | Params, key: CryptoKey, data: Source): Promise<ArrayBuffer> {
      const params = normalized(algorithm), state = stateOf(key, params.name, "sign");
      const signature = host.cryptoSign(state.id, schemeOf(params, state), bufferBytes(data));
      if (signature === null) throw fail("OperationError", "");
      return signature.buffer;
    }
    async verify(algorithm: string | Params, key: CryptoKey, signature: Source, data: Source): Promise<boolean> {
      const params = normalized(algorithm), state = stateOf(key, params.name, "verify");
      return host.cryptoVerify(state.id, schemeOf(params, state), bufferBytes(signature), bufferBytes(data));
    }
    async deriveBits(algorithm: Params, key: CryptoKey, length: number): Promise<ArrayBuffer> {
      if (length === null || length === undefined) throw fail("OperationError", "No length was specified");
      return derive(algorithm, key, Number(length), "deriveBits").buffer;
    }
    async deriveKey(algorithm: Params, key: CryptoKey, derived: string | Params, extractable: boolean, keyUsages: Iterable<string>): Promise<CryptoKey> {
      const params = normalized(derived), length = secretLength(params), given = checkedUsages(keyUsages, params.name, "secret");
      return importSecret("raw", derive(algorithm, key, length, "deriveKey"), params, Boolean(extractable), given);
    }
    async wrapKey(format: string, key: CryptoKey, wrappingKey: CryptoKey, algorithm: Params): Promise<ArrayBuffer> {
      stateOf(wrappingKey, normalized(algorithm).name, "wrapKey");
      const data = await this.exportKey(format, key);
      return crypt(algorithm, wrappingKey, data instanceof ArrayBuffer ? new Uint8Array(data) : host.utf8Encode(JSON.stringify(data)), "wrapKey");
    }
    async unwrapKey(format: string, wrapped: Source, unwrappingKey: CryptoKey, algorithm: Params, unwrapped: string | Params, extractable: boolean,
        keyUsages: Iterable<string>): Promise<CryptoKey> {
      const data = crypt(algorithm, unwrappingKey, bufferBytes(wrapped), "unwrapKey");
      let jwk: Jwk | undefined;
      if (format === "jwk") {
        try { jwk = JSON.parse(host.utf8Decode(new Uint8Array(data))); }
        catch { throw fail("DataError", "Unwrapped key is not a JSON object"); }
      }
      return this.importKey(format, jwk ?? data, unwrapped, extractable, keyUsages);
    }
  }
  webInterfaces(SubtleCrypto);

  const subtle = new SubtleCrypto(secret);
  const typedArrayName = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(Uint8Array.prototype), Symbol.toStringTag)!.get!;
  const randomTypes = new Set(["Int8Array", "Uint8Array", "Uint8ClampedArray", "Int16Array", "Uint16Array",
    "Int32Array", "Uint32Array", "BigInt64Array", "BigUint64Array"]);
  class Crypto {
    constructor(token: typeof secret) { if (token !== secret) throw new TypeError("Illegal constructor"); }
    get subtle(): SubtleCrypto { return subtle; }
    randomUUID(): string { return host.randomUUID(); }
    getRandomValues<T extends ArrayBufferView>(view: T): T {
      if (!randomTypes.has(typedArrayName.call(view))) {
        throw new DOMException("Expected an integer typed array", "TypeMismatchError");
      }
      const bytes = bufferBytes(view);
      if (bytes.byteLength > 65536) throw new DOMException("Random value quota exceeded", "QuotaExceededError");
      bytes.set(host.randomBytes(bytes.byteLength));
      return view;
    }
  }

  Object.assign(global, { crypto: new Crypto(secret), Crypto, SubtleCrypto, CryptoKey });
}
