use aes::cipher::block_padding::{NoPadding, Pkcs7};
use aes::cipher::{BlockDecryptMut, BlockEncryptMut, KeyInit, KeyIvInit};
use aes::{Aes128, Aes192, Aes256};
use aes_gcm::aead::consts::U12;
use aes_gcm::aead::Aead;
use aes_gcm::{Aes128Gcm, Aes256Gcm, AesGcm, Nonce};

type Aes192Gcm = AesGcm<Aes192, U12>;
use base64::Engine;
use base64::engine::general_purpose::{STANDARD as BASE64_STD, URL_SAFE_NO_PAD};
use hmac::{Hmac, Mac};
use md5::Md5;
use p256::ecdsa::signature::{Signer as EcdsaSigner, Verifier as EcdsaVerifier};
use p256::ecdsa::{Signature as P256Signature, SigningKey as P256SigningKey, VerifyingKey as P256VerifyingKey};
use p256::pkcs8::{
    DecodePrivateKey, DecodePublicKey, EncodePrivateKey, EncodePublicKey,
};
use pbkdf2::pbkdf2_hmac;
use rand::RngCore;
use rand::rngs::OsRng;
use rsa::pkcs1v15::{Pkcs1v15Sign, SigningKey as RsaSigningKey, VerifyingKey as RsaVerifyingKey};
use rsa::signature::SignatureEncoding;
use rsa::traits::{PrivateKeyParts, PublicKeyParts};
use rsa::{BigUint, RsaPrivateKey, RsaPublicKey};
use rquickjs::function::Func;
use rquickjs::{Ctx, Result as JsResult};
use serde_json::{Value, json};
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha384, Sha512};

const MAX_RANDOM_BYTES: usize = 64 * 1024;
const MAX_PBKDF2_ITERATIONS: u32 = 250_000;
const MAX_PBKDF2_KEY_BITS: usize = 8192;
const MAX_PBKDF2_INPUT_BYTES: usize = 64 * 1024;
const MAX_RSA_MODULUS_BITS: usize = 4096;

pub fn register_crypto_bridge(ctx: &Ctx<'_>) -> JsResult<()> {
    let globals = ctx.globals();

    globals.set(
        "__crypto_get_random_values_hex",
        Func::from(|len: i64| -> String {
            let n = len.clamp(0, MAX_RANDOM_BYTES as i64) as usize;
            let mut buf = vec![0u8; n];
            OsRng.fill_bytes(&mut buf);
            hex::encode(buf)
        }),
    )?;

    globals.set(
        "__crypto_digest_hex_raw",
        Func::from(|alg: String, data_hex: String| -> String {
            let data = decode_hex_lenient(&data_hex);
            crypto_digest(&alg, &data)
                .map(hex::encode)
                .unwrap_or_default()
        }),
    )?;

    globals.set(
        "__crypto_hmac_hex_raw",
        Func::from(|alg: String, key_hex: String, data_hex: String| -> String {
            let key = decode_hex_lenient(&key_hex);
            let data = decode_hex_lenient(&data_hex);
            crypto_hmac(&alg, &key, &data)
                .map(hex::encode)
                .unwrap_or_default()
        }),
    )?;

    globals.set(
        "__crypto_pbkdf2_hex",
        Func::from(
            |ctx: Ctx<'_>,
             pass_hex: String,
             salt_hex: String,
             iter: i64,
             key_bits: i64,
             alg: String|
             -> JsResult<String> {
                if iter <= 0 || iter > MAX_PBKDF2_ITERATIONS as i64 {
                    return Err(rquickjs::Exception::throw_range(
                        &ctx,
                        &format!("PBKDF2 iterations out of bounds: {iter}"),
                    ));
                }
                if key_bits <= 0 || key_bits > MAX_PBKDF2_KEY_BITS as i64 || key_bits % 8 != 0 {
                    return Err(rquickjs::Exception::throw_range(
                        &ctx,
                        &format!("PBKDF2 key_bits invalid: {key_bits}"),
                    ));
                }
                if pass_hex.len() > MAX_PBKDF2_INPUT_BYTES * 2
                    || salt_hex.len() > MAX_PBKDF2_INPUT_BYTES * 2
                {
                    return Err(rquickjs::Exception::throw_range(
                        &ctx,
                        "PBKDF2 input exceeds maximum length",
                    ));
                }
                let pass = decode_hex_lenient(&pass_hex);
                let salt = decode_hex_lenient(&salt_hex);
                crypto_pbkdf2(&pass, &salt, iter as u32, key_bits as usize, &alg)
                    .map(hex::encode)
                    .map_err(|e| rquickjs::Exception::throw_message(&ctx, &e))
            },
        ),
    )?;

    globals.set(
        "__crypto_aes_encrypt_hex",
        Func::from(
            |ctx: Ctx<'_>,
             mode: String,
             key_hex: String,
             iv_hex: String,
             data_hex: String|
             -> JsResult<String> {
                let key = decode_hex_lenient(&key_hex);
                let iv = decode_hex_lenient(&iv_hex);
                let data = decode_hex_lenient(&data_hex);
                crypto_aes_encrypt(&mode, &key, &iv, &data)
                    .map(hex::encode)
                    .map_err(|e| rquickjs::Exception::throw_message(&ctx, &e))
            },
        ),
    )?;

    globals.set(
        "__crypto_aes_decrypt_hex",
        Func::from(
            |ctx: Ctx<'_>,
             mode: String,
             key_hex: String,
             iv_hex: String,
             data_hex: String|
             -> JsResult<String> {
                let key = decode_hex_lenient(&key_hex);
                let iv = decode_hex_lenient(&iv_hex);
                let data = decode_hex_lenient(&data_hex);
                crypto_aes_decrypt(&mode, &key, &iv, &data)
                    .map(hex::encode)
                    .map_err(|e| rquickjs::Exception::throw_message(&ctx, &e))
            },
        ),
    )?;

    globals.set(
        "__crypto_sign_hex",
        Func::from(
            |ctx: Ctx<'_>, alg: String, key_hex: String, data_hex: String| -> JsResult<String> {
                ensure_ecdsa_sha256(&alg)
                    .map_err(|e| rquickjs::Exception::throw_message(&ctx, &e))?;
                let key = decode_hex_lenient(&key_hex);
                let data = decode_hex_lenient(&data_hex);
                Ok(crypto_sign(&alg, &key, &data)
                    .map(hex::encode)
                    .unwrap_or_default())
            },
        ),
    )?;

    globals.set(
        "__crypto_verify_hex",
        Func::from(
            |ctx: Ctx<'_>,
             alg: String,
             key_hex: String,
             sig_hex: String,
             data_hex: String|
             -> JsResult<bool> {
                ensure_ecdsa_sha256(&alg)
                    .map_err(|e| rquickjs::Exception::throw_message(&ctx, &e))?;
                let key = decode_hex_lenient(&key_hex);
                let sig = decode_hex_lenient(&sig_hex);
                let data = decode_hex_lenient(&data_hex);
                Ok(crypto_verify(&alg, &key, &sig, &data).unwrap_or(false))
            },
        ),
    )?;

    globals.set(
        "__crypto_jwk_to_key_hex",
        Func::from(|jwk_json: String, alg_name: String| -> String {
            jwk_to_key_material(&jwk_json, &alg_name)
                .map(|(kind, bytes)| json!({ "type": kind, "hex": hex::encode(bytes) }).to_string())
                .unwrap_or_default()
        }),
    )?;

    globals.set(
        "__crypto_key_to_jwk_json",
        Func::from(|key_type: String, alg_name: String, hash_name: String, key_hex: String| -> String {
            let bytes = decode_hex_lenient(&key_hex);
            key_material_to_jwk(&key_type, &alg_name, &hash_name, &bytes).unwrap_or_default()
        }),
    )?;

    // Legacy string helpers (ref parity)
    globals.set(
        "__crypto_digest_hex",
        Func::from(|alg: String, data: String| -> String {
            crypto_digest(&alg, data.as_bytes())
                .map(hex::encode)
                .unwrap_or_default()
        }),
    )?;

    globals.set(
        "__crypto_hmac_hex",
        Func::from(|alg: String, key: String, data: String| -> String {
            crypto_hmac(&alg, key.as_bytes(), data.as_bytes())
                .map(hex::encode)
                .unwrap_or_default()
        }),
    )?;

    globals.set(
        "__crypto_base64_encode",
        Func::from(|data: String| -> String { BASE64_STD.encode(data.as_bytes()) }),
    )?;

    globals.set(
        "__crypto_base64_decode",
        Func::from(|data: String| -> String {
            let bytes = decode_base64_lenient(&data).unwrap_or_default();
            String::from_utf8_lossy(&bytes).into_owned()
        }),
    )?;

    globals.set(
        "__crypto_utf8_to_hex",
        Func::from(|data: String| -> String { hex::encode(data.as_bytes()) }),
    )?;

    globals.set(
        "__crypto_hex_to_utf8",
        Func::from(|data_hex: String| -> String {
            let bytes = decode_hex_lenient(&data_hex);
            String::from_utf8_lossy(&bytes).into_owned()
        }),
    )?;

    Ok(())
}

pub fn decode_hex_lenient(raw: &str) -> Vec<u8> {
    let cleaned: String = raw
        .trim()
        .strip_prefix("0x")
        .or_else(|| raw.trim().strip_prefix("0X"))
        .unwrap_or(raw.trim())
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .collect();
    if cleaned.is_empty() {
        return Vec::new();
    }
    let even = if cleaned.len() % 2 == 1 {
        format!("0{cleaned}")
    } else {
        cleaned
    };
    hex::decode(even).unwrap_or_default()
}

pub fn decode_base64_lenient(raw: &str) -> Result<Vec<u8>, String> {
    let mut s: String = raw
        .chars()
        .filter(|c| !matches!(c, '\n' | '\r' | ' ' | '\t'))
        .map(|c| match c {
            '-' => '+',
            '_' => '/',
            other => other,
        })
        .collect();
    let rem = s.len() % 4;
    if rem != 0 {
        for _ in 0..(4 - rem) {
            s.push('=');
        }
    }
    BASE64_STD
        .decode(s)
        .map_err(|e| format!("invalid base64: {e}"))
}

fn norm_token(raw: &str) -> String {
    raw.chars()
        .filter(|c| !matches!(c, '-' | '_' | '/' | ' '))
        .collect::<String>()
        .to_ascii_uppercase()
}

pub fn crypto_digest(alg: &str, data: &[u8]) -> Result<Vec<u8>, String> {
    match norm_token(alg).as_str() {
        "MD5" => Ok(Md5::digest(data).to_vec()),
        "SHA1" => Ok(Sha1::digest(data).to_vec()),
        "SHA256" => Ok(Sha256::digest(data).to_vec()),
        "SHA384" => Ok(Sha384::digest(data).to_vec()),
        "SHA512" => Ok(Sha512::digest(data).to_vec()),
        _ => Err(format!("unsupported digest algorithm: {alg}")),
    }
}

pub fn crypto_hmac(alg: &str, key: &[u8], data: &[u8]) -> Result<Vec<u8>, String> {
    let tok = norm_token(alg);
    let inner = tok.strip_prefix("HMAC").unwrap_or(&tok);
    macro_rules! do_hmac {
        ($hash:ty) => {{
            let mut mac = <Hmac<$hash> as Mac>::new_from_slice(key)
                .map_err(|e| format!("hmac init failed: {e}"))?;
            mac.update(data);
            Ok(mac.finalize().into_bytes().to_vec())
        }};
    }
    match inner {
        "MD5" => do_hmac!(Md5),
        "SHA1" => do_hmac!(Sha1),
        "SHA256" => do_hmac!(Sha256),
        "SHA384" => do_hmac!(Sha384),
        "SHA512" => do_hmac!(Sha512),
        _ => Err(format!("unsupported HMAC algorithm: {alg}")),
    }
}

pub fn crypto_pbkdf2(
    password: &[u8],
    salt: &[u8],
    iterations: u32,
    key_bits: usize,
    alg: &str,
) -> Result<Vec<u8>, String> {
    if iterations == 0 || iterations > MAX_PBKDF2_ITERATIONS {
        return Err(format!("PBKDF2 iterations out of bounds: {iterations}"));
    }
    if key_bits == 0 || key_bits % 8 != 0 || key_bits > MAX_PBKDF2_KEY_BITS {
        return Err(format!("PBKDF2 key_bits invalid: {key_bits}"));
    }
    let mut out = vec![0u8; key_bits / 8];
    let tok = norm_token(alg);
    let inner = tok.strip_prefix("HMAC").unwrap_or(&tok);
    match inner {
        "SHA1" => pbkdf2_hmac::<Sha1>(password, salt, iterations, &mut out),
        "SHA256" => pbkdf2_hmac::<Sha256>(password, salt, iterations, &mut out),
        "SHA384" => pbkdf2_hmac::<Sha384>(password, salt, iterations, &mut out),
        "SHA512" => pbkdf2_hmac::<Sha512>(password, salt, iterations, &mut out),
        _ => return Err(format!("unsupported PBKDF2 PRF: {alg}")),
    }
    Ok(out)
}

/// OpenSSL `EVP_BytesToKey` (MD5, iteration 1) used by CryptoJS passphrase encryption.
pub fn evp_bytes_to_key_md5(password: &[u8], salt: &[u8], key_len: usize, iv_len: usize) -> (Vec<u8>, Vec<u8>) {
    let target = key_len + iv_len;
    let mut derived = Vec::with_capacity(target);
    let mut block: Vec<u8> = Vec::new();
    while derived.len() < target {
        let mut h = Md5::new();
        h.update(&block);
        h.update(password);
        h.update(salt);
        block = h.finalize().to_vec();
        let take = (target - derived.len()).min(block.len());
        derived.extend_from_slice(&block[..take]);
    }
    let iv = derived.split_off(key_len);
    (derived, iv)
}

pub fn crypto_aes_encrypt(mode: &str, key: &[u8], iv: &[u8], data: &[u8]) -> Result<Vec<u8>, String> {
    let tok = norm_token(mode);
    let no_pad = tok.contains("NOPADDING");
    if tok.contains("GCM") {
        if iv.len() != 12 {
            return Err("AES-GCM requires a 12-byte IV".to_owned());
        }
        let nonce = Nonce::from_slice(iv);
        return match key.len() {
            16 => Aes128Gcm::new_from_slice(key)
                .map_err(|e| e.to_string())?
                .encrypt(nonce, data)
                .map_err(|e| e.to_string()),
            24 => Aes192Gcm::new_from_slice(key)
                .map_err(|e| e.to_string())?
                .encrypt(nonce, data)
                .map_err(|e| e.to_string()),
            32 => Aes256Gcm::new_from_slice(key)
                .map_err(|e| e.to_string())?
                .encrypt(nonce, data)
                .map_err(|e| e.to_string()),
            _ => Err("AES key must be 16, 24, or 32 bytes".to_owned()),
        };
    }

    if tok.contains("ECB") {
        macro_rules! ecb_enc {
            ($cipher:ty) => {{
                let enc = ecb::Encryptor::<$cipher>::new_from_slice(key)
                    .map_err(|e| e.to_string())?;
                if no_pad {
                    if data.len() % 16 != 0 {
                        return Err("AES-ECB NoPadding input must be multiple of 16 bytes".to_owned());
                    }
                    let mut buf = data.to_vec();
                    let out = enc
                        .encrypt_padded_mut::<NoPadding>(&mut buf, data.len())
                        .map_err(|e| e.to_string())?;
                    Ok(out.to_vec())
                } else {
                    let mut buf = vec![0u8; data.len() + 16];
                    buf[..data.len()].copy_from_slice(data);
                    let out = enc
                        .encrypt_padded_mut::<Pkcs7>(&mut buf, data.len())
                        .map_err(|e| e.to_string())?;
                    Ok(out.to_vec())
                }
            }};
        }
        return match key.len() {
            16 => ecb_enc!(Aes128),
            24 => ecb_enc!(Aes192),
            32 => ecb_enc!(Aes256),
            _ => Err("AES key must be 16, 24, or 32 bytes".to_owned()),
        };
    }

    if iv.len() != 16 {
        return Err("AES-CBC requires a 16-byte IV".to_owned());
    }
    macro_rules! cbc_enc {
        ($cipher:ty) => {{
            let enc = cbc::Encryptor::<$cipher>::new_from_slices(key, iv)
                .map_err(|e| e.to_string())?;
            if no_pad {
                if data.len() % 16 != 0 {
                    return Err("AES-CBC NoPadding input must be multiple of 16 bytes".to_owned());
                }
                let mut buf = data.to_vec();
                let out = enc
                    .encrypt_padded_mut::<NoPadding>(&mut buf, data.len())
                    .map_err(|e| e.to_string())?;
                Ok(out.to_vec())
            } else {
                let mut buf = vec![0u8; data.len() + 16];
                buf[..data.len()].copy_from_slice(data);
                let out = enc
                    .encrypt_padded_mut::<Pkcs7>(&mut buf, data.len())
                    .map_err(|e| e.to_string())?;
                Ok(out.to_vec())
            }
        }};
    }
    match key.len() {
        16 => cbc_enc!(Aes128),
        24 => cbc_enc!(Aes192),
        32 => cbc_enc!(Aes256),
        _ => Err("AES key must be 16, 24, or 32 bytes".to_owned()),
    }
}

pub fn crypto_aes_decrypt(mode: &str, key: &[u8], iv: &[u8], data: &[u8]) -> Result<Vec<u8>, String> {
    let tok = norm_token(mode);
    let no_pad = tok.contains("NOPADDING");
    if tok.contains("GCM") {
        if iv.len() != 12 {
            return Err("AES-GCM requires a 12-byte IV".to_owned());
        }
        let nonce = Nonce::from_slice(iv);
        return match key.len() {
            16 => Aes128Gcm::new_from_slice(key)
                .map_err(|e| e.to_string())?
                .decrypt(nonce, data)
                .map_err(|e| e.to_string()),
            24 => Aes192Gcm::new_from_slice(key)
                .map_err(|e| e.to_string())?
                .decrypt(nonce, data)
                .map_err(|e| e.to_string()),
            32 => Aes256Gcm::new_from_slice(key)
                .map_err(|e| e.to_string())?
                .decrypt(nonce, data)
                .map_err(|e| e.to_string()),
            _ => Err("AES key must be 16, 24, or 32 bytes".to_owned()),
        };
    }

    if tok.contains("ECB") {
        macro_rules! ecb_dec {
            ($cipher:ty) => {{
                let dec = ecb::Decryptor::<$cipher>::new_from_slice(key)
                    .map_err(|e| e.to_string())?;
                let mut buf = data.to_vec();
                if no_pad {
                    let out = dec
                        .decrypt_padded_mut::<NoPadding>(&mut buf)
                        .map_err(|e| e.to_string())?;
                    Ok(out.to_vec())
                } else {
                    let out = dec
                        .decrypt_padded_mut::<Pkcs7>(&mut buf)
                        .map_err(|e| e.to_string())?;
                    Ok(out.to_vec())
                }
            }};
        }
        return match key.len() {
            16 => ecb_dec!(Aes128),
            24 => ecb_dec!(Aes192),
            32 => ecb_dec!(Aes256),
            _ => Err("AES key must be 16, 24, or 32 bytes".to_owned()),
        };
    }

    if iv.len() != 16 {
        return Err("AES-CBC requires a 16-byte IV".to_owned());
    }
    macro_rules! cbc_dec {
        ($cipher:ty) => {{
            let dec = cbc::Decryptor::<$cipher>::new_from_slices(key, iv)
                .map_err(|e| e.to_string())?;
            let mut buf = data.to_vec();
            if no_pad {
                let out = dec
                    .decrypt_padded_mut::<NoPadding>(&mut buf)
                    .map_err(|e| e.to_string())?;
                Ok(out.to_vec())
            } else {
                let out = dec
                    .decrypt_padded_mut::<Pkcs7>(&mut buf)
                    .map_err(|e| e.to_string())?;
                Ok(out.to_vec())
            }
        }};
    }
    match key.len() {
        16 => cbc_dec!(Aes128),
        24 => cbc_dec!(Aes192),
        32 => cbc_dec!(Aes256),
        _ => Err("AES key must be 16, 24, or 32 bytes".to_owned()),
    }
}

/// RFC 8017 §9.2 ASN.1 DER DigestInfo prefix for SHA-1.
const SHA1_DIGEST_INFO_PREFIX: [u8; 15] = [
    0x30, 0x21, 0x30, 0x09, 0x06, 0x05, 0x2b, 0x0e, 0x03, 0x02, 0x1a, 0x05, 0x00, 0x04, 0x14,
];

fn ensure_ecdsa_sha256(alg: &str) -> Result<(), String> {
    let tok = norm_token(alg);
    if tok.contains("ECDSA") && tok != "ECDSASHA256" && tok != "ECDSA" {
        return Err(format!(
            "unsupported ECDSA hash algorithm '{alg}' (only SHA-256 is supported)"
        ));
    }
    Ok(())
}

pub fn crypto_sign(alg: &str, pkcs8_der: &[u8], data: &[u8]) -> Result<Vec<u8>, String> {
    let upper = alg.to_ascii_uppercase();
    if upper.contains("ECDSA") {
        ensure_ecdsa_sha256(alg)?;
        let sk = P256SigningKey::from_pkcs8_der(pkcs8_der)
            .map_err(|e| format!("invalid ECDSA PKCS#8 key: {e}"))?;
        let sig: P256Signature = sk.sign(data);
        // WebCrypto IEEE P1363 raw r||s (64 bytes for P-256).
        return Ok(sig.to_bytes().to_vec());
    }
    if upper.contains("RSASSA") || upper.contains("RSA") {
        let priv_key = RsaPrivateKey::from_pkcs8_der(pkcs8_der)
            .map_err(|e| format!("invalid RSA PKCS#8 key: {e}"))?;
        let sig_bytes = if upper.contains("SHA1") {
            let digest = Sha1::digest(data);
            let scheme = Pkcs1v15Sign {
                hash_len: Some(20),
                prefix: Box::new(SHA1_DIGEST_INFO_PREFIX),
            };
            priv_key
                .sign(scheme, &digest)
                .map_err(|e| format!("RSA SHA-1 sign failed: {e}"))?
        } else if upper.contains("SHA384") {
            let signing_key = RsaSigningKey::<Sha384>::new(priv_key);
            signing_key.sign(data).to_vec()
        } else if upper.contains("SHA512") {
            let signing_key = RsaSigningKey::<Sha512>::new(priv_key);
            signing_key.sign(data).to_vec()
        } else {
            let signing_key = RsaSigningKey::<Sha256>::new(priv_key);
            signing_key.sign(data).to_vec()
        };
        return Ok(sig_bytes);
    }
    Err(format!("unsupported signing algorithm: {alg}"))
}

pub fn crypto_verify(alg: &str, spki_der: &[u8], sig: &[u8], data: &[u8]) -> Result<bool, String> {
    let upper = alg.to_ascii_uppercase();
    if upper.contains("ECDSA") {
        ensure_ecdsa_sha256(alg)?;
        let vk = P256VerifyingKey::from_public_key_der(spki_der)
            .map_err(|e| format!("invalid ECDSA SPKI key: {e}"))?;
        let parsed = if sig.len() == 64 {
            P256Signature::from_slice(sig)
        } else {
            P256Signature::from_der(sig)
        }
        .map_err(|e| format!("invalid ECDSA signature: {e}"))?;
        return Ok(vk.verify(data, &parsed).is_ok());
    }
    if upper.contains("RSASSA") || upper.contains("RSA") {
        let pub_key = RsaPublicKey::from_public_key_der(spki_der)
            .map_err(|e| format!("invalid RSA SPKI key: {e}"))?;
        let ok = if upper.contains("SHA1") {
            let digest = Sha1::digest(data);
            let scheme = Pkcs1v15Sign {
                hash_len: Some(20),
                prefix: Box::new(SHA1_DIGEST_INFO_PREFIX),
            };
            pub_key.verify(scheme, &digest, sig).is_ok()
        } else {
            let parsed = rsa::pkcs1v15::Signature::try_from(sig)
                .map_err(|e| format!("invalid RSA signature: {e}"))?;
            if upper.contains("SHA384") {
                RsaVerifyingKey::<Sha384>::new(pub_key)
                    .verify(data, &parsed)
                    .is_ok()
            } else if upper.contains("SHA512") {
                RsaVerifyingKey::<Sha512>::new(pub_key)
                    .verify(data, &parsed)
                    .is_ok()
            } else {
                RsaVerifyingKey::<Sha256>::new(pub_key)
                    .verify(data, &parsed)
                    .is_ok()
            }
        };
        return Ok(ok);
    }
    Err(format!("unsupported verify algorithm: {alg}"))
}

fn jwk_b64_decode(v: &Value, field: &str) -> Result<Vec<u8>, String> {
    let raw = v
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("JWK missing '{field}'"))?;
    URL_SAFE_NO_PAD
        .decode(raw.trim_end_matches('='))
        .map_err(|e| format!("JWK invalid base64url '{field}': {e}"))
}

fn jwk_to_key_material(jwk_json: &str, _alg_name: &str) -> Result<(&'static str, Vec<u8>), String> {
    let jwk: Value =
        serde_json::from_str(jwk_json).map_err(|e| format!("invalid JWK JSON: {e}"))?;
    let kty = jwk
        .get("kty")
        .and_then(Value::as_str)
        .ok_or_else(|| "JWK missing 'kty'".to_owned())?;
    match kty {
        "oct" => Ok(("secret", jwk_b64_decode(&jwk, "k")?)),
        "EC" => {
            let crv = jwk.get("crv").and_then(Value::as_str).unwrap_or("");
            if crv != "P-256" {
                return Err(format!("unsupported EC JWK curve: {crv}"));
            }
            if jwk.get("d").is_some() {
                let d = jwk_b64_decode(&jwk, "d")?;
                let sk = p256::SecretKey::from_slice(&d)
                    .map_err(|e| format!("invalid P-256 JWK 'd': {e}"))?;
                let der = sk
                    .to_pkcs8_der()
                    .map_err(|e| format!("PKCS#8 encode failed: {e}"))?;
                Ok(("private", der.as_bytes().to_vec()))
            } else {
                let x = jwk_b64_decode(&jwk, "x")?;
                let y = jwk_b64_decode(&jwk, "y")?;
                let mut uncompressed = Vec::with_capacity(1 + x.len() + y.len());
                uncompressed.push(0x04);
                uncompressed.extend_from_slice(&x);
                uncompressed.extend_from_slice(&y);
                let pk = p256::PublicKey::from_sec1_bytes(&uncompressed)
                    .map_err(|e| format!("invalid P-256 JWK x/y: {e}"))?;
                let der = pk
                    .to_public_key_der()
                    .map_err(|e| format!("SPKI encode failed: {e}"))?;
                Ok(("public", der.as_bytes().to_vec()))
            }
        }
        "RSA" => {
            let n = BigUint::from_bytes_be(&jwk_b64_decode(&jwk, "n")?);
            let e = BigUint::from_bytes_be(&jwk_b64_decode(&jwk, "e")?);
            if n.bits() == 0 || n.bits() > MAX_RSA_MODULUS_BITS {
                return Err(format!(
                    "RSA modulus size out of bounds: {} bits (max {MAX_RSA_MODULUS_BITS})",
                    n.bits()
                ));
            }
            if jwk.get("d").is_some() {
                let d = BigUint::from_bytes_be(&jwk_b64_decode(&jwk, "d")?);
                let p = BigUint::from_bytes_be(&jwk_b64_decode(&jwk, "p")?);
                let q = BigUint::from_bytes_be(&jwk_b64_decode(&jwk, "q")?);
                let priv_key = RsaPrivateKey::from_components(n, e, d, vec![p, q])
                    .map_err(|err| format!("invalid RSA private JWK: {err}"))?;
                let der = priv_key
                    .to_pkcs8_der()
                    .map_err(|err| format!("RSA PKCS#8 encode failed: {err}"))?;
                Ok(("private", der.as_bytes().to_vec()))
            } else {
                let pub_key = RsaPublicKey::new(n, e)
                    .map_err(|err| format!("invalid RSA public JWK: {err}"))?;
                let der = pub_key
                    .to_public_key_der()
                    .map_err(|err| format!("RSA SPKI encode failed: {err}"))?;
                Ok(("public", der.as_bytes().to_vec()))
            }
        }
        other => Err(format!("unsupported JWK kty: {other}")),
    }
}

fn key_material_to_jwk(
    key_type: &str,
    alg_name: &str,
    hash_name: &str,
    bytes: &[u8],
) -> Result<String, String> {
    let upper_alg = alg_name.to_ascii_uppercase();
    if key_type == "secret" {
        let mut obj = serde_json::Map::new();
        obj.insert("kty".to_owned(), Value::String("oct".to_owned()));
        obj.insert("k".to_owned(), Value::String(URL_SAFE_NO_PAD.encode(bytes)));
        obj.insert("ext".to_owned(), Value::Bool(true));
        if upper_alg.contains("AES-GCM") {
            let bits = bytes.len() * 8;
            obj.insert("alg".to_owned(), Value::String(format!("A{bits}GCM")));
        } else if upper_alg.contains("AES-CBC") {
            let bits = bytes.len() * 8;
            obj.insert("alg".to_owned(), Value::String(format!("A{bits}CBC")));
        } else if upper_alg.contains("HMAC") {
            let h = norm_token(hash_name);
            let suffix = match h.as_str() {
                "SHA1" => "1",
                "SHA384" => "384",
                "SHA512" => "512",
                _ => "256",
            };
            obj.insert("alg".to_owned(), Value::String(format!("HS{suffix}")));
        }
        return Ok(Value::Object(obj).to_string());
    }

    if upper_alg.contains("ECDSA") {
        if key_type == "private" {
            let sk = P256SigningKey::from_pkcs8_der(bytes).map_err(|e| e.to_string())?;
            let vk = sk.verifying_key();
            let point = vk.to_encoded_point(false);
            let x = point.x().ok_or("missing x")?;
            let y = point.y().ok_or("missing y")?;
            return Ok(json!({
                "kty": "EC",
                "crv": "P-256",
                "x": URL_SAFE_NO_PAD.encode(x),
                "y": URL_SAFE_NO_PAD.encode(y),
                "d": URL_SAFE_NO_PAD.encode(sk.to_bytes()),
                "ext": true
            })
            .to_string());
        } else {
            let vk = P256VerifyingKey::from_public_key_der(bytes).map_err(|e| e.to_string())?;
            let point = vk.to_encoded_point(false);
            let x = point.x().ok_or("missing x")?;
            let y = point.y().ok_or("missing y")?;
            return Ok(json!({
                "kty": "EC",
                "crv": "P-256",
                "x": URL_SAFE_NO_PAD.encode(x),
                "y": URL_SAFE_NO_PAD.encode(y),
                "ext": true
            })
            .to_string());
        }
    }

    if upper_alg.contains("RSA") {
        if key_type == "private" {
            let priv_key = RsaPrivateKey::from_pkcs8_der(bytes).map_err(|e| e.to_string())?;
            let primes = priv_key.primes();
            if primes.len() < 2 {
                return Err("RSA private key missing primes".to_owned());
            }
            let p = &primes[0];
            let q = &primes[1];
            let one = BigUint::from(1u32);
            let dp = priv_key.d() % (p - &one);
            let dq = priv_key.d() % (q - &one);
            let mut obj = serde_json::Map::new();
            obj.insert("kty".to_owned(), Value::String("RSA".to_owned()));
            obj.insert("n".to_owned(), Value::String(URL_SAFE_NO_PAD.encode(priv_key.n().to_bytes_be())));
            obj.insert("e".to_owned(), Value::String(URL_SAFE_NO_PAD.encode(priv_key.e().to_bytes_be())));
            obj.insert("d".to_owned(), Value::String(URL_SAFE_NO_PAD.encode(priv_key.d().to_bytes_be())));
            obj.insert("p".to_owned(), Value::String(URL_SAFE_NO_PAD.encode(p.to_bytes_be())));
            obj.insert("q".to_owned(), Value::String(URL_SAFE_NO_PAD.encode(q.to_bytes_be())));
            obj.insert("dp".to_owned(), Value::String(URL_SAFE_NO_PAD.encode(dp.to_bytes_be())));
            obj.insert("dq".to_owned(), Value::String(URL_SAFE_NO_PAD.encode(dq.to_bytes_be())));
            if let Some(qinv) = priv_key.qinv() {
                let (_, qinv_bytes) = qinv.to_bytes_be();
                obj.insert("qi".to_owned(), Value::String(URL_SAFE_NO_PAD.encode(qinv_bytes)));
            }
            obj.insert("ext".to_owned(), Value::Bool(true));
            return Ok(Value::Object(obj).to_string());
        } else {
            let pub_key = RsaPublicKey::from_public_key_der(bytes).map_err(|e| e.to_string())?;
            return Ok(json!({
                "kty": "RSA",
                "n": URL_SAFE_NO_PAD.encode(pub_key.n().to_bytes_be()),
                "e": URL_SAFE_NO_PAD.encode(pub_key.e().to_bytes_be()),
                "ext": true
            })
            .to_string());
        }
    }

    Err(format!("unsupported JWK export algorithm: {alg_name}"))
}
