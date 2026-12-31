// SPDX-License-Identifier: MIT

//! The keys and operations of `crypto.subtle`. vellium-dom's `web-crypto.ts`
//! reads and writes the formats of keys. Here a key is raw bytes, a PKCS#1 key,
//! a point, or a scalar or seed with its public part after it.

use std::collections::HashMap;

use ring::{
    aead, digest, hkdf, hmac, pbkdf2,
    rand::SystemRandom,
    signature::{self, KeyPair},
};
use v8::{Function, FunctionCallbackArguments, Local, Object, PinScope, ReturnValue, Value};

use crate::{
    bindings::{set, string, throw, unsigned},
    context_slots::ContextSlots,
    network::{bytes, bytes_value},
};

#[derive(Default)]
struct Keys {
    last_id: u32,
    keys: HashMap<u32, Key>,
}

struct Key {
    bytes: Vec<u8>,
    extractable: bool,
    /// Bits in the order that `web-crypto.ts` has them in.
    usages: u32,
}

const DECRYPT: u32 = 1 << 1;
const SIGN: u32 = 1 << 2;
const VERIFY: u32 = 1 << 3;
const DERIVE: u32 = 1 << 4 | 1 << 5;
const UNWRAP: u32 = 1 << 7;

pub(crate) fn install(scope: &mut PinScope<'_, '_>, host: Local<'_, Object>) -> Option<()> {
    scope.set_context_slot(Keys::default());
    for (name, callback) in [
        ("cryptoDigest", Function::new(scope, digest_bytes)),
        ("cryptoImportKey", Function::new(scope, import_key)),
        ("cryptoExportKey", Function::new(scope, export_key)),
        ("cryptoForgetKey", Function::new(scope, forget_key)),
        ("cryptoAesGcm", Function::new(scope, aes_gcm)),
        ("cryptoSign", Function::new(scope, sign)),
        ("cryptoVerify", Function::new(scope, verify)),
        ("cryptoDerive", Function::new(scope, derive)),
        ("cryptoPublicKey", Function::new(scope, public_key)),
        ("cryptoGenerateKey", Function::new(scope, generate_key)),
    ] {
        set(scope, host, name, callback?.into())?;
    }
    Some(())
}

/// Bytes, or null where an operation failed.
fn answer(scope: &mut PinScope<'_, '_>, data: Option<Vec<u8>>, result: &mut ReturnValue<'_>) {
    let data = data.and_then(|data| bytes_value(scope, data));
    result.set(data.unwrap_or_else(|| v8::null(scope).into()));
}

fn hash(name: &str) -> Option<&'static digest::Algorithm> {
    Some(match name {
        "SHA-1" => &digest::SHA1_FOR_LEGACY_USE_ONLY,
        "SHA-256" => &digest::SHA256,
        "SHA-384" => &digest::SHA384,
        "SHA-512" => &digest::SHA512,
        _ => return None,
    })
}

fn digest_bytes(
    scope: &mut PinScope<'_, '_>,
    args: FunctionCallbackArguments<'_>,
    mut result: ReturnValue<'_>,
) {
    let name = string(scope, args.get(0)).unwrap_or_default();
    let data = hash(&name).zip(bytes(args.get(1)));
    let digest = data.map(|(hash, data)| digest::digest(hash, &data).as_ref().to_vec());
    answer(scope, digest, &mut result);
}

fn import_key(
    scope: &mut PinScope<'_, '_>,
    args: FunctionCallbackArguments<'_>,
    mut result: ReturnValue<'_>,
) {
    let (Some(bytes), Some(usages)) = (bytes(args.get(0)), unsigned(args.get(2))) else {
        throw(scope, "invalid key", false);
        return;
    };
    let extractable = args.get(1).is_true();
    let keys = scope.context_slot_mut::<Keys>().expect("keys installed");
    keys.last_id += 1;
    let key = Key {
        bytes,
        extractable,
        usages,
    };
    keys.keys.insert(keys.last_id, key);
    result.set_uint32(keys.last_id);
}

fn export_key(
    scope: &mut PinScope<'_, '_>,
    args: FunctionCallbackArguments<'_>,
    mut result: ReturnValue<'_>,
) {
    let key = unsigned(args.get(0))
        .and_then(|id| scope.context_slot::<Keys>()?.keys.get(&id))
        .filter(|key| key.extractable)
        .map(|key| key.bytes.clone());
    if let Some(value) = key.and_then(|key| bytes_value(scope, key)) {
        result.set(value);
    } else {
        throw(scope, "the key cannot be exported", false);
    }
}

fn forget_key(
    scope: &mut PinScope<'_, '_>,
    args: FunctionCallbackArguments<'_>,
    _: ReturnValue<'_>,
) {
    if let Some(id) = unsigned(args.get(0)) {
        scope
            .context_slot_mut::<Keys>()
            .expect("keys installed")
            .keys
            .remove(&id);
    }
}

/// The bytes of a key that may do this.
fn key<'a>(scope: &'a PinScope<'_, '_>, id: Local<'_, Value>, usage: u32) -> Option<&'a [u8]> {
    let key = scope.context_slot::<Keys>()?.keys.get(&unsigned(id)?)?;
    (key.usages & usage != 0).then_some(&key.bytes)
}

fn encrypt_or_decrypt(
    scope: &PinScope<'_, '_>,
    args: &FunctionCallbackArguments<'_>,
) -> Option<Vec<u8>> {
    let usage = unsigned(args.get(4))?;
    let key = key(scope, args.get(0), usage)?;
    let algorithm = if key.len() == 16 {
        &aead::AES_128_GCM
    } else {
        &aead::AES_256_GCM
    };
    let key = aead::LessSafeKey::new(aead::UnboundKey::new(algorithm, key).ok()?);
    let nonce = aead::Nonce::try_assume_unique_for_key(&bytes(args.get(1))?).ok()?;
    let aad = aead::Aad::from(bytes(args.get(2))?);
    let mut data = bytes(args.get(3))?;
    if usage & (DECRYPT | UNWRAP) == 0 {
        key.seal_in_place_append_tag(nonce, aad, &mut data).ok()?;
    } else {
        let length = key.open_in_place(nonce, aad, &mut data).ok()?.len();
        data.truncate(length);
    }
    Some(data)
}

fn aes_gcm(
    scope: &mut PinScope<'_, '_>,
    args: FunctionCallbackArguments<'_>,
    mut result: ReturnValue<'_>,
) {
    let data = encrypt_or_decrypt(scope, &args);
    answer(scope, data, &mut result);
}

fn hmac_algorithm(hash: &str) -> Option<hmac::Algorithm> {
    Some(match hash {
        "SHA-1" => hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY,
        "SHA-256" => hmac::HMAC_SHA256,
        "SHA-384" => hmac::HMAC_SHA384,
        "SHA-512" => hmac::HMAC_SHA512,
        _ => return None,
    })
}

fn ecdsa_key(curve: &str, key: &[u8]) -> Option<signature::EcdsaKeyPair> {
    let (algorithm, size) = match curve {
        "P-256" => (&signature::ECDSA_P256_SHA256_FIXED_SIGNING, 32),
        "P-384" => (&signature::ECDSA_P384_SHA384_FIXED_SIGNING, 48),
        _ => return None,
    };
    let (scalar, point) = key.split_at_checked(size)?;
    let random = SystemRandom::new();
    signature::EcdsaKeyPair::from_private_key_and_public_key(algorithm, scalar, point, &random).ok()
}

/// An Ed25519 key from a seed, with or without its public part.
fn ed25519_key(key: &[u8]) -> Option<signature::Ed25519KeyPair> {
    let (seed, public) = key.split_at_checked(32)?;
    if public.is_empty() {
        signature::Ed25519KeyPair::from_seed_unchecked(seed).ok()
    } else {
        signature::Ed25519KeyPair::from_seed_and_public_key(seed, public).ok()
    }
}

fn signed(scheme: &str, key: &[u8], data: &[u8]) -> Option<Vec<u8>> {
    let random = SystemRandom::new();
    let (name, hash) = scheme.split_once(' ').unwrap_or((scheme, ""));
    let padding: &dyn signature::RsaEncoding = match (name, hash) {
        ("HMAC", _) => {
            let key = hmac::Key::new(hmac_algorithm(hash)?, key);
            return Some(hmac::sign(&key, data).as_ref().to_vec());
        }
        ("P-256" | "P-384", _) => {
            let signature = ecdsa_key(name, key)?.sign(&random, data).ok()?;
            return Some(signature.as_ref().to_vec());
        }
        ("Ed25519", _) => return Some(ed25519_key(key)?.sign(data).as_ref().to_vec()),
        ("RSASSA-PKCS1-v1_5", "SHA-256") => &signature::RSA_PKCS1_SHA256,
        ("RSASSA-PKCS1-v1_5", "SHA-384") => &signature::RSA_PKCS1_SHA384,
        ("RSASSA-PKCS1-v1_5", "SHA-512") => &signature::RSA_PKCS1_SHA512,
        ("RSA-PSS", "SHA-256") => &signature::RSA_PSS_SHA256,
        ("RSA-PSS", "SHA-384") => &signature::RSA_PSS_SHA384,
        ("RSA-PSS", "SHA-512") => &signature::RSA_PSS_SHA512,
        _ => return None,
    };
    let key = signature::RsaKeyPair::from_der(key).ok()?;
    let mut signature = vec![0; key.public().modulus_len()];
    key.sign(padding, &random, data, &mut signature).ok()?;
    Some(signature)
}

fn sign(
    scope: &mut PinScope<'_, '_>,
    args: FunctionCallbackArguments<'_>,
    mut result: ReturnValue<'_>,
) {
    let scheme = string(scope, args.get(1)).unwrap_or_default();
    let key = key(scope, args.get(0), SIGN);
    let signature = key
        .zip(bytes(args.get(2)))
        .and_then(|(key, data)| signed(&scheme, key, &data));
    answer(scope, signature, &mut result);
}

fn is_signed(scheme: &str, key: &[u8], signature: &[u8], data: &[u8]) -> Option<bool> {
    let (name, hash) = scheme.split_once(' ').unwrap_or((scheme, ""));
    let algorithm: &dyn signature::VerificationAlgorithm = match (name, hash) {
        ("HMAC", _) => {
            let key = hmac::Key::new(hmac_algorithm(hash)?, key);
            return Some(hmac::verify(&key, data, signature).is_ok());
        }
        ("P-256", _) => &signature::ECDSA_P256_SHA256_FIXED,
        ("P-384", _) => &signature::ECDSA_P384_SHA384_FIXED,
        ("Ed25519", _) => &signature::ED25519,
        ("RSASSA-PKCS1-v1_5", "SHA-1") => &signature::RSA_PKCS1_2048_8192_SHA1_FOR_LEGACY_USE_ONLY,
        ("RSASSA-PKCS1-v1_5", "SHA-256") => &signature::RSA_PKCS1_2048_8192_SHA256,
        ("RSASSA-PKCS1-v1_5", "SHA-384") => &signature::RSA_PKCS1_2048_8192_SHA384,
        ("RSASSA-PKCS1-v1_5", "SHA-512") => &signature::RSA_PKCS1_2048_8192_SHA512,
        ("RSA-PSS", "SHA-256") => &signature::RSA_PSS_2048_8192_SHA256,
        ("RSA-PSS", "SHA-384") => &signature::RSA_PSS_2048_8192_SHA384,
        ("RSA-PSS", "SHA-512") => &signature::RSA_PSS_2048_8192_SHA512,
        _ => return None,
    };
    let key = signature::UnparsedPublicKey::new(algorithm, key);
    Some(key.verify(data, signature).is_ok())
}

fn verify(
    scope: &mut PinScope<'_, '_>,
    args: FunctionCallbackArguments<'_>,
    mut result: ReturnValue<'_>,
) {
    let scheme = string(scope, args.get(1)).unwrap_or_default();
    let key = key(scope, args.get(0), VERIFY);
    let given = key.zip(bytes(args.get(2))).zip(bytes(args.get(3)));
    let is_good =
        given.and_then(|((key, signature), data)| is_signed(&scheme, key, &signature, &data));
    result.set_bool(is_good.unwrap_or(false));
}

struct Length(usize);

impl hkdf::KeyType for Length {
    fn len(&self) -> usize {
        self.0
    }
}

struct Derivation {
    scheme: String,
    salt: Vec<u8>,
    info: Vec<u8>,
    iterations: u32,
    length: usize,
}

fn derived(key: &[u8], how: &Derivation) -> Option<Vec<u8>> {
    let (name, hash) = how.scheme.split_once(' ')?;
    if name == "PBKDF2" {
        let algorithm = match hash {
            "SHA-1" => pbkdf2::PBKDF2_HMAC_SHA1,
            "SHA-256" => pbkdf2::PBKDF2_HMAC_SHA256,
            "SHA-384" => pbkdf2::PBKDF2_HMAC_SHA384,
            "SHA-512" => pbkdf2::PBKDF2_HMAC_SHA512,
            _ => return None,
        };
        let mut output = vec![0; how.length];
        if how.length != 0 {
            pbkdf2::derive(
                algorithm,
                how.iterations.try_into().ok()?,
                &how.salt,
                key,
                &mut output,
            );
        }
        return Some(output);
    }
    let algorithm = match hash {
        "SHA-1" => hkdf::HKDF_SHA1_FOR_LEGACY_USE_ONLY,
        "SHA-256" => hkdf::HKDF_SHA256,
        "SHA-384" => hkdf::HKDF_SHA384,
        "SHA-512" => hkdf::HKDF_SHA512,
        _ => return None,
    };
    let mut output = vec![0; how.length];
    let secret = hkdf::Salt::new(algorithm, &how.salt).extract(key);
    let info = [&how.info[..]];
    let expanded = secret.expand(&info, Length(how.length)).ok()?;
    expanded.fill(&mut output).ok()?;
    Some(output)
}

/// `(key, scheme, salt, info, iterations, length, usage)`.
fn derive(
    scope: &mut PinScope<'_, '_>,
    args: FunctionCallbackArguments<'_>,
    mut result: ReturnValue<'_>,
) {
    /// More than any use of it, so that a mistake does not take all memory.
    const MOST: u32 = 1 << 24;
    let how = (|| {
        Some(Derivation {
            scheme: string(scope, args.get(1))?,
            salt: bytes(args.get(2))?,
            info: bytes(args.get(3))?,
            iterations: unsigned(args.get(4))?,
            length: unsigned(args.get(5)).filter(|&length| length <= MOST)? as usize,
        })
    })();
    let key = key(scope, args.get(0), DERIVE);
    let output = key.zip(how).and_then(|(key, how)| derived(key, &how));
    answer(scope, output, &mut result);
}

fn public_part(kind: &str, key: &[u8]) -> Option<Vec<u8>> {
    Some(match kind {
        "RSA" => {
            let key = signature::RsaKeyPair::from_der(key).ok()?;
            key.public_key().as_ref().to_vec()
        }
        "Ed25519" => ed25519_key(key)?.public_key().as_ref().to_vec(),
        _ => ecdsa_key(kind, key)?.public_key().as_ref().to_vec(),
    })
}

fn public_key(
    scope: &mut PinScope<'_, '_>,
    args: FunctionCallbackArguments<'_>,
    mut result: ReturnValue<'_>,
) {
    let kind = string(scope, args.get(0)).unwrap_or_default();
    let public = bytes(args.get(1)).and_then(|key| public_part(&kind, &key));
    answer(scope, public, &mut result);
}

/// A new private key with its public part after it.
fn new_key(kind: &str) -> Option<Vec<u8>> {
    let random = SystemRandom::new();
    if kind == "Ed25519" {
        let seed = crate::data::random(32)?;
        let public = public_part(kind, &seed)?;
        return Some([seed, public].concat());
    }
    let (algorithm, size) = match kind {
        "P-256" => (&signature::ECDSA_P256_SHA256_FIXED_SIGNING, 32),
        "P-384" => (&signature::ECDSA_P384_SHA384_FIXED_SIGNING, 48),
        _ => return None,
    };
    let document = signature::EcdsaKeyPair::generate_pkcs8(algorithm, &random).ok()?;
    let pair = signature::EcdsaKeyPair::from_pkcs8(algorithm, document.as_ref(), &random).ok()?;
    let point = pair.public_key().as_ref();
    // The scalar comes before the point, with the tag and lengths of both between.
    let scalar_end = document.as_ref().len() - point.len() - 5;
    let scalar = document.as_ref().get(scalar_end - size..scalar_end)?;
    let key = [scalar, point].concat();
    // Only a scalar that belongs to the point makes a key.
    ecdsa_key(kind, &key).map(|_| key)
}

fn generate_key(
    scope: &mut PinScope<'_, '_>,
    args: FunctionCallbackArguments<'_>,
    mut result: ReturnValue<'_>,
) {
    let kind = string(scope, args.get(0)).unwrap_or_default();
    answer(scope, new_key(&kind), &mut result);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_keys_sign_what_their_public_parts_verify() {
        for kind in ["P-256", "P-384", "Ed25519"] {
            let key = new_key(kind).unwrap();
            let public = public_part(kind, &key).unwrap();
            assert!(key.ends_with(&public));
            let signature = signed(kind, &key, b"text").unwrap();
            assert_eq!(is_signed(kind, &public, &signature, b"text"), Some(true));
            assert_eq!(is_signed(kind, &public, &signature, b"other"), Some(false));
        }
    }
}
