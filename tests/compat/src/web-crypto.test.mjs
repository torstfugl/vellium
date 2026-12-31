// SPDX-License-Identifier: MIT
// crypto.subtle signs, derives, reads and writes keys as Chromium does, and
// jose works on it.

import assert from "node:assert/strict";
import { webcrypto } from "node:crypto";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { gated, inBoth, result } from "./same-page.mjs";

const { subtle } = webcrypto;
const names = {
  rsa: { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256", modulusLength: 2048, publicExponent: new Uint8Array([1, 0, 1]) },
  pss: { name: "RSA-PSS", hash: "SHA-384", modulusLength: 3072, publicExponent: new Uint8Array([1, 0, 1]) },
  p256: { name: "ECDSA", namedCurve: "P-256", hash: "SHA-256" }, p384: { name: "ECDSA", namedCurve: "P-384", hash: "SHA-384" }, ed: { name: "Ed25519" },
};
/** Keys that Node made, in all formats, each with a signature of "text". */
async function makeKeys() {
  const keys = {}, text = new TextEncoder().encode("text"), numbers = (data) => [...new Uint8Array(data)];
  for (const [name, algorithm] of Object.entries(names)) {
    const { privateKey, publicKey } = await subtle.generateKey(algorithm, true, ["sign", "verify"]);
    keys[name] = {
      algorithm: { ...algorithm, publicExponent: undefined, modulusLength: undefined },
      pkcs8: numbers(await subtle.exportKey("pkcs8", privateKey)), spki: numbers(await subtle.exportKey("spki", publicKey)),
      privateJwk: await subtle.exportKey("jwk", privateKey), publicJwk: await subtle.exportKey("jwk", publicKey),
      signature: numbers(await subtle.sign({ ...algorithm, saltLength: 48 }, privateKey, text)),
    };
  }
  return keys;
}

const script = String.raw`
const { subtle } = crypto, log = {};
const hex = (data) => Array.from(new Uint8Array(data), (byte) => byte.toString(16).padStart(2, "0")).join("");
const bytes = (text) => new TextEncoder().encode(text), text = bytes("text");
const why = (promise) => promise.then((value) => value instanceof ArrayBuffer ? hex(value) : value instanceof CryptoKey ? show(value) : value, (error) => error.name);
const show = (key) => [key.type, key.extractable, key.usages, Object.entries(key.algorithm).map(([name, value]) => [name, value instanceof Uint8Array ? hex(value) : value?.name ?? value]).sort(), String(key)];
(async () => {
  log.digests = [];
  for (const name of ["SHA-1", "sha-256", "SHA-384", { name: "SHA-512" }, "MD5"]) log.digests.push(await why(subtle.digest(name, text)));
  log.hmac = [];
  for (const hash of ["SHA-1", "SHA-256", "SHA-384", "SHA-512"]) {
    const key = await subtle.importKey("raw", bytes("secret"), { name: "hmac", hash }, true, ["verify", "sign"]);
    const signature = await subtle.sign("HMAC", key, text);
    log.hmac.push(show(key), hex(signature), await subtle.verify("HMAC", key, signature, text), await subtle.verify("HMAC", key, signature, bytes("other")), await subtle.verify("HMAC", key, signature.slice(1), text), await subtle.exportKey("jwk", key), hex(await subtle.exportKey("raw", key)));
  }
  log.generated = [];
  for (const [algorithm, usages] of [[{ name: "HMAC", hash: "SHA-256" }, ["sign"]], [{ name: "HMAC", hash: "SHA-512", length: 256 }, ["verify"]], [{ name: "AES-GCM", length: 256 }, ["encrypt", "wrapKey"]], [{ name: "ECDSA", namedCurve: "P-256" }, ["sign", "verify"]],
    [{ name: "ECDSA", namedCurve: "P-384" }, ["sign"]], ["Ed25519", ["sign", "verify"]], [{ name: "ECDSA", namedCurve: "P-256" }, ["verify"]], [{ name: "HMAC", hash: "SHA-256" }, []], [{ name: "HMAC", hash: "SHA-256" }, ["encrypt"]], [{ name: "HMAC" }, ["sign"]], [{ name: "Nothing" }, ["sign"]]]) {
    const made = await subtle.generateKey(algorithm, false, usages).catch((error) => error.name);
    log.generated.push(made instanceof CryptoKey ? show(made) : made.privateKey ? [show(made.privateKey), show(made.publicKey)] : made);
  }
  for (const [name, { algorithm, pkcs8, spki, privateJwk, publicJwk, signature }] of Object.entries(keys)) {
    const own = log["keys " + name] = [], sign = { ...algorithm, saltLength: 48 }, given = Uint8Array.from(signature);
    const pairs = [[await subtle.importKey("pkcs8", Uint8Array.from(pkcs8), algorithm, true, ["sign"]), await subtle.importKey("spki", Uint8Array.from(spki), algorithm, true, ["verify"])],
      [await subtle.importKey("jwk", { ...privateJwk, key_ops: undefined }, algorithm, true, ["sign"]), await subtle.importKey("jwk", publicJwk, algorithm, true, ["verify"])]];
    for (const [privateKey, publicKey] of pairs) {
      const made = await subtle.sign(sign, privateKey, text);
      if (name === "rsa" || name === "ed") own.push(hex(made));
      own.push(show(privateKey), show(publicKey), made.byteLength, await subtle.verify(sign, publicKey, made, text), await subtle.verify(sign, publicKey, given, text), await subtle.verify(sign, publicKey, given, bytes("other")));
      own.push(hex(await subtle.exportKey("pkcs8", privateKey)) === hex(Uint8Array.from(pkcs8)), hex(await subtle.exportKey("spki", publicKey)) === hex(Uint8Array.from(spki)));
      own.push(await subtle.exportKey("jwk", privateKey), await subtle.exportKey("jwk", publicKey), await why(subtle.exportKey("raw", publicKey)), await why(subtle.exportKey("spki", privateKey)));
    }
    const cut = Uint8Array.from(spki).slice(0, -1), turned = Uint8Array.from(spki);
    turned[turned.length - 10] ^= 1;
    own.push(await why(subtle.importKey("spki", cut, algorithm, true, ["verify"])), await why(subtle.importKey("jwk", { ...publicJwk, kty: "oct" }, algorithm, true, ["verify"])), await why(subtle.importKey("jwk", { ...publicJwk, use: "enc" }, algorithm, true, ["verify"])),
      await why(subtle.importKey("jwk", publicJwk, algorithm, true, ["sign"])), await why(subtle.importKey("pkcs8", Uint8Array.from(pkcs8), algorithm, true, [])));
    if (algorithm.name === "ECDSA") own.push(await why(subtle.importKey("spki", turned, algorithm, true, ["verify"])));
  }
  log.derived = [];
  for (const hash of ["SHA-1", "SHA-256", "SHA-512"]) {
    const password = await subtle.importKey("raw", bytes("password"), "PBKDF2", false, ["deriveBits", "deriveKey"]), secret = await subtle.importKey("raw", bytes("secret"), "HKDF", false, ["deriveBits", "deriveKey"]);
    const slow = { name: "PBKDF2", hash, salt: bytes("salt"), iterations: 1000 }, fast = { name: "HKDF", hash, salt: bytes("salt"), info: bytes("info") };
    log.derived.push(show(password), hex(await subtle.deriveBits(slow, password, 256)), hex(await subtle.deriveBits(fast, secret, 512)), await why(subtle.deriveBits(fast, secret, 255 * 512 * 8)), await why(subtle.deriveBits({ ...slow, iterations: 0 }, password, 256)));
    const key = await subtle.deriveKey(slow, password, { name: "AES-GCM", length: 256 }, true, ["encrypt", "decrypt"]), mac = await subtle.deriveKey(fast, secret, { name: "HMAC", hash: "SHA-256" }, true, ["sign"]);
    log.derived.push(show(key), hex(await subtle.exportKey("raw", key)), show(mac), hex(await subtle.exportKey("raw", mac)));
  }
  const wrapping = await subtle.importKey("raw", new Uint8Array(32), "AES-GCM", false, ["wrapKey", "unwrapKey"]), gcm = { name: "AES-GCM", iv: new Uint8Array(12) };
  const inside = await subtle.importKey("raw", bytes("secret"), { name: "HMAC", hash: "SHA-256" }, true, ["sign"]);
  const wrapped = await subtle.wrapKey("raw", inside, wrapping, gcm), asJwk = await subtle.wrapKey("jwk", inside, wrapping, gcm);
  log.wrapped = [hex(wrapped), show(await subtle.unwrapKey("raw", wrapped, wrapping, gcm, { name: "HMAC", hash: "SHA-256" }, true, ["sign"])), (await subtle.exportKey("jwk", await subtle.unwrapKey("jwk", asJwk, wrapping, gcm, { name: "HMAC", hash: "SHA-256" }, true, ["sign"]))).k,
    await why(subtle.encrypt(gcm, wrapping, text)), await why(subtle.unwrapKey("raw", wrapped.slice(1), wrapping, gcm, { name: "HMAC", hash: "SHA-256" }, true, ["sign"]))];
  const hidden = await subtle.importKey("raw", bytes("secret"), { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
  log.refused = [await why(subtle.exportKey("raw", hidden)), await why(subtle.verify("HMAC", hidden, text, text)), await why(subtle.sign("Ed25519", hidden, text)), await why(subtle.sign("HMAC", {}, text)), await why(subtle.importKey("odd", text, "HKDF", false, ["deriveBits"])),
    await why(subtle.importKey("raw", text, "HKDF", true, ["deriveBits"])), await why(subtle.importKey("raw", new Uint8Array(5), "AES-GCM", true, ["encrypt"])), await why(subtle.importKey("raw", new Uint8Array(0), { name: "HMAC", hash: "SHA-1" }, true, ["sign"]))];
  window.result = log;
})().catch((error) => { window.result = { ...log, failed: String(error.stack) }; });
`;

test("keys and signatures are as in Chromium", gated, async () => {
  const keys = await makeKeys();
  const [expected, seen] = await inBoth(`<!doctype html><meta charset=utf-8><script>const keys = ${JSON.stringify(keys)};${script}</script>`, result);
  assert.equal(expected.failed, undefined);
  for (const name of Object.keys(expected)) assert.deepEqual(seen[name], expected[name], name);
});

test("jose signs, verifies and encrypts tokens", gated, async () => {
  const keys = await makeKeys(), folders = { jose: fileURLToPath(new URL("../../../node_modules/jose/dist/webapi", import.meta.url)) };
  const [expected, seen] = await inBoth(`<!doctype html><meta charset=utf-8><script type=module>import * as jose from "/jose/index.js"; const keys = ${JSON.stringify(keys)};${String.raw`
    const log = {}, why = (promise) => promise.then((value) => value, (error) => error.code ?? error.name);
    const secret = new TextEncoder().encode("a secret that is long enough for all of these algorithms, at 64 bytes or more.");
    const claims = (token) => new jose.SignJWT({ role: "me" }).setProtectedHeader({ alg: token }).setIssuedAt(1).setSubject("someone").setExpirationTime(4e9);
    try {
      for (const alg of ["HS256", "HS384", "HS512"]) {
        const token = await claims(alg).sign(secret);
        log[alg] = [token, (await jose.jwtVerify(token, secret)).payload, await why(jose.jwtVerify(token.slice(0, -4) + "AAAA", secret))];
      }
      for (const [alg, name] of [["RS256", "rsa"], ["PS384", "pss"], ["ES256", "p256"], ["ES384", "p384"], ["EdDSA", "ed"]]) {
        const { key_ops, alg: _, ...own } = keys[name].privateJwk, { key_ops: __, alg: ___, ...other } = keys[name].publicJwk;
        const token = await claims(alg).sign(await jose.importJWK(own, alg)), publicKey = await jose.importJWK(other, alg);
        const pem = await jose.exportSPKI(await jose.importJWK({ ...other, ext: true }, alg));
        log[alg] = [(await jose.jwtVerify(token, publicKey)).payload, (await jose.jwtVerify(token, await jose.importSPKI(pem, alg))).protectedHeader, pem.split("\n")[0], await jose.calculateJwkThumbprint(other) !== ""];
        const set = jose.createLocalJWKSet({ keys: [{ ...other, alg, kid: "1" }] });
        log[alg].push((await jose.jwtVerify(token, set)).payload.sub);
      }
      const direct = await new jose.EncryptJWT({ role: "me" }).setProtectedHeader({ alg: "dir", enc: "A256GCM" }).encrypt(secret.slice(0, 32));
      log.encrypted = [(await jose.jwtDecrypt(direct, secret.slice(0, 32))).payload, await why(jose.jwtDecrypt(direct, secret.slice(1, 33)))];
      const pair = await jose.generateKeyPair("ES256");
      log.pair = (await jose.jwtVerify(await claims("ES256").sign(pair.privateKey), pair.publicKey)).payload;
    } catch (error) { log.failed = String(error.stack); }
    window.result = log;
  `}</script>`, result, { folders });
  assert.equal(expected.failed, undefined);
  for (const name of Object.keys(expected)) assert.deepEqual(seen[name], expected[name], name);
});
