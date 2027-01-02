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
const MAX_RSA_PKCS8_DER_BYTES: usize = 8 * 1024;
const MAX_RSA_SPKI_DER_BYTES: usize = 4 * 1024;
const MAX_CRYPTO_DATA_BYTES: usize = 4 * 1024 * 1024;
const MAX_CRYPTO_HEX_CHARS: usize = MAX_CRYPTO_DATA_BYTES * 2;
const MAX_CODEC_ENCODED_BYTES: usize = 8 * 1024 * 1024;
const MAX_HMAC_KEY_BYTES: usize = 64 * 1024;
const MAX_AES_KEY_BYTES: usize = 32;
const MAX_AES_KEY_HEX_CHARS: usize = 128;
const MAX_AES_IV_BYTES: usize = 16;
const MAX_AES_IV_HEX_CHARS: usize = 64;
const MAX_SIGN_KEY_BYTES: usize = MAX_RSA_PKCS8_DER_BYTES;
const MAX_SIGNATURE_BYTES: usize = 1024;
const MAX_JWK_JSON_BYTES: usize = 32 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AesMode {
    Gcm,
    Ecb,
    Cbc,
}

fn ensure_bytes_within(len: usize, max: usize, label: &str) -> Result<(), String> {
    if len > max {
        return Err(format!("{label} length {len} exceeds maximum of {max} bytes"));
    }
    Ok(())
}

fn ensure_len_within(ctx: &Ctx<'_>, len: usize, max: usize, label: &str) -> JsResult<()> {
    if len > max {
        return Err(rquickjs::Exception::throw_range(
            ctx,
            &format!("{label} length {len} exceeds maximum of {max}"),
        ));
    }
    Ok(())
}

fn parse_aes_mode(mode: &str) -> Result<(AesMode, bool), String> {
    let tok = norm_token(mode);
    let rem = tok
        .strip_prefix("AES128")
        .or_else(|| tok.strip_prefix("AES192"))
        .or_else(|| tok.strip_prefix("AES256"))
        .or_else(|| tok.strip_prefix("AES"))
        .unwrap_or(&tok);

    let (aes_mode, pad_tok) = if let Some(rest) = rem.strip_prefix("GCM") {
        (AesMode::Gcm, rest)
    } else if let Some(rest) = rem.strip_prefix("ECB") {
        (AesMode::Ecb, rest)
    } else if let Some(rest) = rem.strip_prefix("CBC") {
        (AesMode::Cbc, rest)
    } else {
        return Err(format!("unsupported AES mode: {mode}"));
    };

    let no_pad = match pad_tok {
        "" => false,
        "NOPADDING" => true,
        "PKCS7" | "PKCS7PADDING" | "PKCS5" | "PKCS5PADDING" => {
            if aes_mode == AesMode::Gcm {
                return Err(format!("AES-GCM does not support padding: {mode}"));
            }
            false
        }
        _ => return Err(format!("unsupported AES padding in mode: {mode}")),
    };
    Ok((aes_mode, no_pad))
}

pub fn register_crypto_bridge(ctx: &Ctx<'_>) -> JsResult<()> {
    let globals = ctx.globals();

    globals.set(
        "__crypto_get_random_values_hex",
        Func::from(|ctx: Ctx<'_>, len: i64| -> JsResult<String> {
            if len < 0 || len > MAX_RANDOM_BYTES as i64 {
                return Err(rquickjs::Exception::throw_range(
                    &ctx,
                    &format!(
                        "getRandomValues byteLength out of bounds: {len} (max {MAX_RANDOM_BYTES})"
                    ),
                ));
            }
            let mut buf = vec![0u8; len as usize];
            OsRng.fill_bytes(&mut buf);
            Ok(hex::encode(buf))
        }),
    )?;

    globals.set(
        "__crypto_digest_hex_raw",
        Func::from(|ctx: Ctx<'_>, alg: String, data_hex: String| -> JsResult<String> {
            ensure_len_within(&ctx, data_hex.len(), MAX_CRYPTO_HEX_CHARS, "digest data hex")?;
            let data = decode_hex_lenient(&data_hex);
            Ok(crypto_digest(&alg, &data)
                .map(hex::encode)
                .unwrap_or_default())
        }),
    )?;

    globals.set(
        "__crypto_hmac_hex_raw",
        Func::from(
            |ctx: Ctx<'_>, alg: String, key_hex: String, data_hex: String| -> JsResult<String> {
                ensure_len_within(&ctx, key_hex.len(), MAX_HMAC_KEY_BYTES * 2, "HMAC key hex")?;
                ensure_len_within(&ctx, data_hex.len(), MAX_CRYPTO_HEX_CHARS, "HMAC data hex")?;
                let key = decode_hex_lenient(&key_hex);
                let data = decode_hex_lenient(&data_hex);
                Ok(crypto_hmac(&alg, &key, &data)
                    .map(hex::encode)
                    .unwrap_or_default())
            },
        ),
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
                ensure_len_within(
                    &ctx,
                    pass_hex.len(),
                    MAX_PBKDF2_INPUT_BYTES * 2,
                    "PBKDF2 password hex",
                )?;
                ensure_len_within(
                    &ctx,
                    salt_hex.len(),
                    MAX_PBKDF2_INPUT_BYTES * 2,
                    "PBKDF2 salt hex",
                )?;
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
                ensure_len_within(&ctx, key_hex.len(), MAX_AES_KEY_HEX_CHARS, "AES key hex")?;
                ensure_len_within(&ctx, iv_hex.len(), MAX_AES_IV_HEX_CHARS, "AES IV hex")?;
                ensure_len_within(&ctx, data_hex.len(), MAX_CRYPTO_HEX_CHARS, "AES data hex")?;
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
                ensure_len_within(&ctx, key_hex.len(), MAX_AES_KEY_HEX_CHARS, "AES key hex")?;
                ensure_len_within(&ctx, iv_hex.len(), MAX_AES_IV_HEX_CHARS, "AES IV hex")?;
                ensure_len_within(&ctx, data_hex.len(), MAX_CRYPTO_HEX_CHARS, "AES data hex")?;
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
                ensure_supported_sign_algorithm(&alg)
                    .map_err(|e| rquickjs::Exception::throw_message(&ctx, &e))?;
                ensure_len_within(&ctx, key_hex.len(), MAX_SIGN_KEY_BYTES * 2, "signing key hex")?;
                ensure_len_within(&ctx, data_hex.len(), MAX_CRYPTO_HEX_CHARS, "signing data hex")?;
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
                ensure_supported_sign_algorithm(&alg)
                    .map_err(|e| rquickjs::Exception::throw_message(&ctx, &e))?;
                ensure_len_within(&ctx, key_hex.len(), MAX_SIGN_KEY_BYTES * 2, "verify key hex")?;
                ensure_len_within(&ctx, sig_hex.len(), MAX_SIGNATURE_BYTES * 2, "signature hex")?;
                ensure_len_within(&ctx, data_hex.len(), MAX_CRYPTO_HEX_CHARS, "verify data hex")?;
                let key = decode_hex_lenient(&key_hex);
                let sig = decode_hex_lenient(&sig_hex);
                let data = decode_hex_lenient(&data_hex);
                Ok(crypto_verify(&alg, &key, &sig, &data).unwrap_or(false))
            },
        ),
    )?;

    globals.set(
        "__crypto_jwk_to_key_hex",
        Func::from(|ctx: Ctx<'_>, jwk_json: String, alg_name: String| -> JsResult<String> {
            ensure_len_within(&ctx, jwk_json.len(), MAX_JWK_JSON_BYTES, "JWK JSON")?;
            Ok(jwk_to_key_material(&jwk_json, &alg_name)
                .map(|(kind, bytes)| json!({ "type": kind, "hex": hex::encode(bytes) }).to_string())
                .unwrap_or_default())
        }),
    )?;

    globals.set(
        "__crypto_key_to_jwk_json",
        Func::from(
            |ctx: Ctx<'_>,
             key_type: String,
             alg_name: String,
             hash_name: String,
             key_hex: String|
             -> JsResult<String> {
                ensure_len_within(&ctx, key_hex.len(), MAX_SIGN_KEY_BYTES * 2, "key material hex")?;
                let bytes = decode_hex_lenient(&key_hex);
                // Preserve empty-string sentinel for malformed non-oversized DER.
                Ok(key_material_to_jwk(&key_type, &alg_name, &hash_name, &bytes)
                    .unwrap_or_default())
            },
        ),
    )?;

    // Legacy string helpers (ref parity)
    globals.set(
        "__crypto_digest_hex",
        Func::from(|ctx: Ctx<'_>, alg: String, data: String| -> JsResult<String> {
            ensure_len_within(&ctx, data.len(), MAX_CRYPTO_DATA_BYTES, "digest data")?;
            Ok(crypto_digest(&alg, data.as_bytes())
                .map(hex::encode)
                .unwrap_or_default())
        }),
    )?;

    globals.set(
        "__crypto_hmac_hex",
        Func::from(|ctx: Ctx<'_>, alg: String, key: String, data: String| -> JsResult<String> {
            ensure_len_within(&ctx, key.len(), MAX_HMAC_KEY_BYTES, "HMAC key")?;
            ensure_len_within(&ctx, data.len(), MAX_CRYPTO_DATA_BYTES, "HMAC data")?;
            Ok(crypto_hmac(&alg, key.as_bytes(), data.as_bytes())
                .map(hex::encode)
                .unwrap_or_default())
        }),
    )?;

    globals.set(
        "__crypto_base64_encode",
        Func::from(|ctx: Ctx<'_>, data: String| -> JsResult<String> {
            ensure_len_within(&ctx, data.len(), MAX_CRYPTO_DATA_BYTES, "base64 encode data")?;
            Ok(BASE64_STD.encode(data.as_bytes()))
        }),
    )?;

    globals.set(
        "__crypto_base64_decode",
        Func::from(|ctx: Ctx<'_>, data: String| -> JsResult<String> {
            ensure_len_within(&ctx, data.len(), MAX_CODEC_ENCODED_BYTES, "base64 decode input")?;
            let bytes = decode_base64_lenient(&data).unwrap_or_default();
            Ok(String::from_utf8_lossy(&bytes).into_owned())
        }),
    )?;

    globals.set(
        "__crypto_utf8_to_hex",
        Func::from(|ctx: Ctx<'_>, data: String| -> JsResult<String> {
            ensure_len_within(&ctx, data.len(), MAX_CRYPTO_DATA_BYTES, "UTF-8 input")?;
            Ok(hex::encode(data.as_bytes()))
        }),
    )?;

    globals.set(
        "__crypto_hex_to_utf8",
        Func::from(|ctx: Ctx<'_>, data_hex: String| -> JsResult<String> {
            ensure_len_within(&ctx, data_hex.len(), MAX_CODEC_ENCODED_BYTES, "hex decode input")?;
            let bytes = decode_hex_lenient(&data_hex);
            Ok(String::from_utf8_lossy(&bytes).into_owned())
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
    ensure_bytes_within(raw.len(), MAX_CODEC_ENCODED_BYTES, "base64 input")?;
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
    ensure_bytes_within(data.len(), MAX_CRYPTO_DATA_BYTES, "digest data")?;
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
    ensure_bytes_within(key.len(), MAX_HMAC_KEY_BYTES, "HMAC key")?;
    ensure_bytes_within(data.len(), MAX_CRYPTO_DATA_BYTES, "HMAC data")?;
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
    ensure_bytes_within(password.len(), MAX_PBKDF2_INPUT_BYTES, "PBKDF2 password")?;
    ensure_bytes_within(salt.len(), MAX_PBKDF2_INPUT_BYTES, "PBKDF2 salt")?;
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
    ensure_bytes_within(key.len(), MAX_AES_KEY_BYTES, "AES key")?;
    ensure_bytes_within(iv.len(), MAX_AES_IV_BYTES, "AES IV")?;
    ensure_bytes_within(data.len(), MAX_CRYPTO_DATA_BYTES, "AES data")?;
    let (aes_mode, no_pad) = parse_aes_mode(mode)?;
    match aes_mode {
        AesMode::Gcm => {
            if iv.len() != 12 {
                return Err("AES-GCM requires a 12-byte IV".to_owned());
            }
            let nonce = Nonce::from_slice(iv);
            match key.len() {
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
            }
        }
        AesMode::Ecb => {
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
            match key.len() {
                16 => ecb_enc!(Aes128),
                24 => ecb_enc!(Aes192),
                32 => ecb_enc!(Aes256),
                _ => Err("AES key must be 16, 24, or 32 bytes".to_owned()),
            }
        }
        AesMode::Cbc => {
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
    }
}

pub fn crypto_aes_decrypt(mode: &str, key: &[u8], iv: &[u8], data: &[u8]) -> Result<Vec<u8>, String> {
    ensure_bytes_within(key.len(), MAX_AES_KEY_BYTES, "AES key")?;
    ensure_bytes_within(iv.len(), MAX_AES_IV_BYTES, "AES IV")?;
    ensure_bytes_within(data.len(), MAX_CRYPTO_DATA_BYTES, "AES data")?;
    let (aes_mode, no_pad) = parse_aes_mode(mode)?;
    match aes_mode {
        AesMode::Gcm => {
            if iv.len() != 12 {
                return Err("AES-GCM requires a 12-byte IV".to_owned());
            }
            let nonce = Nonce::from_slice(iv);
            match key.len() {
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
            }
        }
        AesMode::Ecb => {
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
            match key.len() {
                16 => ecb_dec!(Aes128),
                24 => ecb_dec!(Aes192),
                32 => ecb_dec!(Aes256),
                _ => Err("AES key must be 16, 24, or 32 bytes".to_owned()),
            }
        }
        AesMode::Cbc => {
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
    }
}

/// RFC 8017 §9.2 ASN.1 DER DigestInfo prefix for SHA-1.
const SHA1_DIGEST_INFO_PREFIX: [u8; 15] = [
    0x30, 0x21, 0x30, 0x09, 0x06, 0x05, 0x2b, 0x0e, 0x03, 0x02, 0x1a, 0x05, 0x00, 0x04, 0x14,
];

/// Recognized normalized PKCS#1 v1.5 RSA prefixes, ordered longest-first.
const RSA_SIGN_PREFIXES: [&str; 6] = [
    "RSASSAPKCS1V1.5",
    "RSASSAPKCS1V15",
    "RSAPKCS1V1.5",
    "RSAPKCS1V15",
    "RSASSA",
    "RSA",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RsaHash {
    Sha1,
    Sha256,
    Sha384,
    Sha512,
}

fn validate_rsa_modulus_bits(bits: usize) -> Result<(), String> {
    if bits == 0 || bits > MAX_RSA_MODULUS_BITS {
        return Err(format!(
            "RSA modulus size out of bounds: {bits} bits (max {MAX_RSA_MODULUS_BITS})"
        ));
    }
    Ok(())
}

fn compute_rsa_crt_exponents(
    d: &BigUint,
    p: &BigUint,
    q: &BigUint,
) -> Result<(BigUint, BigUint), String> {
    let one = BigUint::from(1u32);
    if p <= &one || q <= &one {
        return Err("RSA private key prime must be greater than 1".to_owned());
    }
    if p == q {
        return Err("RSA private key primes must be distinct".to_owned());
    }
    Ok((d % (p - &one), d % (q - &one)))
}

fn validate_rsa_der_len(bytes: &[u8], max_bytes: usize, label: &str) -> Result<(), String> {
    if bytes.len() > max_bytes {
        return Err(format!(
            "RSA {label} DER size {} bytes exceeds {max_bytes}-byte limit",
            bytes.len()
        ));
    }
    Ok(())
}

fn parse_rsa_hash(alg: &str) -> Result<RsaHash, String> {
    let tok = norm_token(alg);
    let hash_tok = if let Some(prefix) = RSA_SIGN_PREFIXES.iter().find(|p| tok.starts_with(**p)) {
        &tok[prefix.len()..]
    } else if let Some(prefix) = tok.strip_suffix("WITHRSA") {
        prefix
    } else {
        return Err(format!("unsupported RSA algorithm: {alg}"));
    };

    match hash_tok {
        "SHA1" => Ok(RsaHash::Sha1),
        "SHA256" => Ok(RsaHash::Sha256),
        "SHA384" => Ok(RsaHash::Sha384),
        "SHA512" => Ok(RsaHash::Sha512),
        _ => Err(format!(
            "unsupported RSA hash algorithm '{alg}' (supported: SHA-1, SHA-256, SHA-384, SHA-512)"
        )),
    }
}

fn ensure_ecdsa_sha256(alg: &str) -> Result<(), String> {
    let tok = norm_token(alg);
    if tok.contains("ECDSA") && tok != "ECDSASHA256" && tok != "ECDSA" {
        return Err(format!(
            "unsupported ECDSA hash algorithm '{alg}' (only SHA-256 is supported)"
        ));
    }
    Ok(())
}

fn ensure_supported_sign_algorithm(alg: &str) -> Result<(), String> {
    let tok = norm_token(alg);
    if tok.contains("ECDSA") {
        ensure_ecdsa_sha256(alg)
    } else if tok.contains("RSA") {
        parse_rsa_hash(alg).map(|_| ())
    } else {
        Err(format!("unsupported signing/verify algorithm: {alg}"))
    }
}

fn sign_rsa_with_hash(priv_key: RsaPrivateKey, hash: RsaHash, data: &[u8]) -> Result<Vec<u8>, String> {
    match hash {
        RsaHash::Sha1 => {
            let digest = Sha1::digest(data);
            let scheme = Pkcs1v15Sign {
                hash_len: Some(20),
                prefix: Box::new(SHA1_DIGEST_INFO_PREFIX),
            };
            priv_key
                .sign(scheme, &digest)
                .map_err(|e| format!("RSA SHA-1 sign failed: {e}"))
        }
        RsaHash::Sha256 => RsaSigningKey::<Sha256>::new(priv_key)
            .try_sign(data)
            .map(|s| s.to_vec())
            .map_err(|e| format!("RSA SHA-256 sign failed: {e}")),
        RsaHash::Sha384 => RsaSigningKey::<Sha384>::new(priv_key)
            .try_sign(data)
            .map(|s| s.to_vec())
            .map_err(|e| format!("RSA SHA-384 sign failed: {e}")),
        RsaHash::Sha512 => RsaSigningKey::<Sha512>::new(priv_key)
            .try_sign(data)
            .map(|s| s.to_vec())
            .map_err(|e| format!("RSA SHA-512 sign failed: {e}")),
    }
}

fn verify_rsa_with_hash(
    pub_key: RsaPublicKey,
    hash: RsaHash,
    sig: &[u8],
    data: &[u8],
) -> Result<bool, String> {
    let parse_sig = || {
        rsa::pkcs1v15::Signature::try_from(sig)
            .map_err(|e| format!("invalid RSA signature: {e}"))
    };
    match hash {
        RsaHash::Sha1 => {
            let digest = Sha1::digest(data);
            let scheme = Pkcs1v15Sign {
                hash_len: Some(20),
                prefix: Box::new(SHA1_DIGEST_INFO_PREFIX),
            };
            Ok(pub_key.verify(scheme, &digest, sig).is_ok())
        }
        RsaHash::Sha256 => Ok(RsaVerifyingKey::<Sha256>::new(pub_key)
            .verify(data, &parse_sig()?)
            .is_ok()),
        RsaHash::Sha384 => Ok(RsaVerifyingKey::<Sha384>::new(pub_key)
            .verify(data, &parse_sig()?)
            .is_ok()),
        RsaHash::Sha512 => Ok(RsaVerifyingKey::<Sha512>::new(pub_key)
            .verify(data, &parse_sig()?)
            .is_ok()),
    }
}

pub fn crypto_sign(alg: &str, pkcs8_der: &[u8], data: &[u8]) -> Result<Vec<u8>, String> {
    ensure_bytes_within(pkcs8_der.len(), MAX_SIGN_KEY_BYTES, "signing key")?;
    ensure_bytes_within(data.len(), MAX_CRYPTO_DATA_BYTES, "signing data")?;
    let tok = norm_token(alg);
    if tok.contains("ECDSA") {
        ensure_ecdsa_sha256(alg)?;
        let sk = P256SigningKey::from_pkcs8_der(pkcs8_der)
            .map_err(|e| format!("invalid ECDSA PKCS#8 key: {e}"))?;
        let sig: P256Signature = sk.sign(data);
        // WebCrypto IEEE P1363 raw r||s (64 bytes for P-256).
        return Ok(sig.to_bytes().to_vec());
    }
    if tok.contains("RSA") {
        let hash = parse_rsa_hash(alg)?;
        validate_rsa_der_len(pkcs8_der, MAX_RSA_PKCS8_DER_BYTES, "PKCS#8")?;
        let priv_key = RsaPrivateKey::from_pkcs8_der(pkcs8_der)
            .map_err(|e| format!("invalid RSA PKCS#8 key: {e}"))?;
        validate_rsa_modulus_bits(priv_key.n().bits())?;
        priv_key
            .validate()
            .map_err(|e| format!("invalid RSA private key: {e}"))?;
        return sign_rsa_with_hash(priv_key, hash, data);
    }
    Err(format!("unsupported signing algorithm: {alg}"))
}

pub fn crypto_verify(alg: &str, spki_der: &[u8], sig: &[u8], data: &[u8]) -> Result<bool, String> {
    ensure_bytes_within(spki_der.len(), MAX_SIGN_KEY_BYTES, "verify key")?;
    ensure_bytes_within(sig.len(), MAX_SIGNATURE_BYTES, "signature")?;
    ensure_bytes_within(data.len(), MAX_CRYPTO_DATA_BYTES, "verify data")?;
    let tok = norm_token(alg);
    if tok.contains("ECDSA") {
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
    if tok.contains("RSA") {
        let hash = parse_rsa_hash(alg)?;
        validate_rsa_der_len(spki_der, MAX_RSA_SPKI_DER_BYTES, "SPKI")?;
        let pub_key = RsaPublicKey::from_public_key_der(spki_der)
            .map_err(|e| format!("invalid RSA SPKI key: {e}"))?;
        validate_rsa_modulus_bits(pub_key.n().bits())?;
        return verify_rsa_with_hash(pub_key, hash, sig, data);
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
    ensure_bytes_within(jwk_json.len(), MAX_JWK_JSON_BYTES, "JWK JSON")?;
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
            validate_rsa_modulus_bits(n.bits())?;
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
    ensure_bytes_within(bytes.len(), MAX_SIGN_KEY_BYTES, "key material")?;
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
            validate_rsa_der_len(bytes, MAX_RSA_PKCS8_DER_BYTES, "PKCS#8")?;
            let priv_key = RsaPrivateKey::from_pkcs8_der(bytes).map_err(|e| e.to_string())?;
            validate_rsa_modulus_bits(priv_key.n().bits())?;
            priv_key
                .validate()
                .map_err(|e| format!("invalid RSA private key: {e}"))?;
            let primes = priv_key.primes();
            if primes.len() < 2 {
                return Err("RSA private key missing primes".to_owned());
            }
            let p = &primes[0];
            let q = &primes[1];
            let (dp, dq) = compute_rsa_crt_exponents(priv_key.d(), p, q)?;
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
            validate_rsa_der_len(bytes, MAX_RSA_SPKI_DER_BYTES, "SPKI")?;
            let pub_key = RsaPublicKey::from_public_key_der(bytes).map_err(|e| e.to_string())?;
            validate_rsa_modulus_bits(pub_key.n().bits())?;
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

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_der_len(len: usize, out: &mut Vec<u8>) {
        if len < 128 {
            out.push(len as u8);
            return;
        }
        let raw = len.to_be_bytes();
        let first_nz = raw.iter().position(|&b| b != 0).unwrap_or(raw.len() - 1);
        let slice = &raw[first_nz..];
        out.push(0x80 | slice.len() as u8);
        out.extend_from_slice(slice);
    }

    fn encode_der_tlv(tag: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(2 + payload.len());
        out.push(tag);
        encode_der_len(payload.len(), &mut out);
        out.extend_from_slice(payload);
        out
    }

    fn encode_der_uint(value: &BigUint) -> Vec<u8> {
        let mut bytes = value.to_bytes_be();
        if bytes.is_empty() {
            bytes.push(0);
        } else if bytes[0] & 0x80 != 0 {
            bytes.insert(0, 0);
        }
        encode_der_tlv(0x02, &bytes)
    }

    /// Encodes a crafted PKCS#8 DER RSA PrivateKeyInfo with arbitrary `p` and `q` values.
    fn encode_crafted_rsa_pkcs8_der(p: &BigUint, q: &BigUint) -> Vec<u8> {
        let zero = BigUint::from(0u32);
        let n = BigUint::from(3233u32); // 61 * 53
        let e = BigUint::from(17u32);
        let d = BigUint::from(2753u32);
        let mut rsa_body = Vec::new();
        for field in [&zero, &n, &e, &d, p, q, &zero, &zero, &zero] {
            rsa_body.extend_from_slice(&encode_der_uint(field));
        }
        let rsa_seq = encode_der_tlv(0x30, &rsa_body);
        // rsaEncryption OID 1.2.840.113549.1.1.1 + NULL
        let alg_id = encode_der_tlv(
            0x30,
            &[
                0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01, 0x05, 0x00,
            ],
        );
        let mut pkcs8_body = Vec::new();
        pkcs8_body.extend_from_slice(&encode_der_uint(&zero));
        pkcs8_body.extend_from_slice(&alg_id);
        pkcs8_body.extend_from_slice(&encode_der_tlv(0x04, &rsa_seq));
        encode_der_tlv(0x30, &pkcs8_body)
    }

    #[test]
    fn compute_rsa_crt_exponents_rejects_degenerate_primes() {
        let d = BigUint::from(65537u32);
        let valid_p = BigUint::from(61u32);
        let valid_q = BigUint::from(53u32);
        let zero = BigUint::from(0u32);
        let one = BigUint::from(1u32);

        for (p, q) in [
            (&zero, &valid_q),
            (&one, &valid_q),
            (&valid_p, &zero),
            (&valid_p, &one),
            (&zero, &zero),
            (&one, &one),
            (&valid_p, &valid_p),
        ] {
            assert!(
                compute_rsa_crt_exponents(&d, p, q).is_err(),
                "expected Err for p={p}, q={q}"
            );
        }

        let (dp, dq) = compute_rsa_crt_exponents(&BigUint::from(2753u32), &valid_p, &valid_q)
            .expect("valid primes must succeed");
        assert_eq!(dp, BigUint::from(53u32));
        assert_eq!(dq, BigUint::from(49u32));
    }

    #[test]
    fn key_material_to_jwk_rejects_crafted_primes_and_exports_valid_key() {
        let valid_p = BigUint::from(61u32);
        let valid_q = BigUint::from(53u32);
        let zero = BigUint::from(0u32);
        let one = BigUint::from(1u32);

        for (p, q) in [
            (&zero, &valid_q),
            (&one, &valid_q),
            (&valid_p, &zero),
            (&valid_p, &one),
        ] {
            let crafted = encode_crafted_rsa_pkcs8_der(p, q);
            assert!(
                key_material_to_jwk("private", "RSASSA-PKCS1-V1_5", "SHA256", &crafted).is_err(),
                "crafted DER with p={p}, q={q} must return Err"
            );
        }

        let priv_key = RsaPrivateKey::new(&mut OsRng, 1024).expect("generate RSA-1024");
        let der = priv_key.to_pkcs8_der().expect("encode PKCS#8");
        let jwk_str = key_material_to_jwk("private", "RSASSA-PKCS1-V1_5", "SHA256", der.as_bytes())
            .expect("export valid RSA private key to JWK");
        let jwk: Value = serde_json::from_str(&jwk_str).expect("valid JWK JSON");
        assert_eq!(jwk["kty"], json!("RSA"));
        for field in ["n", "e", "d", "p", "q", "dp", "dq", "qi"] {
            assert!(
                jwk.get(field).and_then(Value::as_str).is_some_and(|s| !s.is_empty()),
                "exported JWK missing non-empty '{field}'"
            );
        }
    }

    #[test]
    fn rsa_sign_and_verify_strict_hash_parsing_and_cross_hash_rejection() {
        let priv_key = RsaPrivateKey::new(&mut OsRng, 1024).expect("generate RSA-1024");
        let pub_key = RsaPublicKey::from(&priv_key);
        let pkcs8 = priv_key.to_pkcs8_der().expect("PKCS#8 DER");
        let spki = pub_key.to_public_key_der().expect("SPKI DER");
        let msg = b"strict-rsa-hash-test-payload";

        let valid_cases = [
            ("RSASSA-PKCS1-v1_5-SHA-1", RsaHash::Sha1),
            ("RSA-SHA-1", RsaHash::Sha1),
            ("RSASSA-PKCS1-v1_5-SHA-256", RsaHash::Sha256),
            ("RSA-SHA-256", RsaHash::Sha256),
            ("RSASSA-PKCS1-v1_5-SHA-384", RsaHash::Sha384),
            ("RSA-SHA-384", RsaHash::Sha384),
            ("RSASSA-PKCS1-v1_5-SHA-512", RsaHash::Sha512),
            ("RSA-SHA-512", RsaHash::Sha512),
            ("RSASSA-PKCS1-v1.5-SHA-384", RsaHash::Sha384),
            ("SHA384withRSA", RsaHash::Sha384),
        ];

        for (alg, expected_hash) in valid_cases {
            assert_eq!(parse_rsa_hash(alg).expect("valid RSA hash"), expected_hash, "alg={alg}");
            let sig = crypto_sign(alg, pkcs8.as_bytes(), msg).expect("sign must succeed");
            assert!(
                crypto_verify(alg, spki.as_bytes(), &sig, msg).expect("verify must succeed"),
                "self-verify failed for {alg}"
            );
            if expected_hash != RsaHash::Sha256 {
                assert!(
                    !crypto_verify("RSA-SHA-256", spki.as_bytes(), &sig, msg)
                        .expect("cross-verify must return Ok(false)"),
                    "{alg} signature must NOT verify as RSA-SHA-256"
                );
            }
        }

        let invalid_algs = [
            "RSA-MD5",
            "RSASSA-PKCS1-v1_5-MD5",
            "RSA-SHA-224",
            "RSA-SHA3-256",
            "RSA-PSS-SHA-256",
            "RSASSA-SHA-256-MD5",
            "MD5withRSA",
            "SHA256withRSA-PSS",
            "RSA-FOO",
            "RSA",
            "RSASSA-PKCS1-v1_5",
        ];
        for alg in invalid_algs {
            assert!(parse_rsa_hash(alg).is_err(), "parse_rsa_hash should reject {alg}");
            assert!(
                ensure_supported_sign_algorithm(alg).is_err(),
                "ensure_supported_sign_algorithm should reject {alg}"
            );
            assert!(
                crypto_sign(alg, pkcs8.as_bytes(), msg).is_err(),
                "crypto_sign should reject {alg}"
            );
            assert!(
                crypto_verify(alg, spki.as_bytes(), &[0u8; 128], msg).is_err(),
                "crypto_verify should reject {alg}"
            );
        }
    }

    #[test]
    fn tiny_rsa_key_and_oversized_der_return_err_without_panic() {
        let tiny_key = RsaPrivateKey::from_components(
            BigUint::from(3233u32),
            BigUint::from(17u32),
            BigUint::from(2753u32),
            vec![BigUint::from(61u32), BigUint::from(53u32)],
        )
        .expect("tiny valid RSA key");
        let tiny_pkcs8 = tiny_key.to_pkcs8_der().expect("encode tiny PKCS#8");
        for alg in ["RSA-SHA-256", "RSA-SHA-384", "RSA-SHA-512"] {
            assert!(
                crypto_sign(alg, tiny_pkcs8.as_bytes(), b"msg").is_err(),
                "tiny key must return Err instead of panicking for {alg}"
            );
        }

        let oversized_pkcs8 = vec![0x30u8; MAX_RSA_PKCS8_DER_BYTES + 1];
        assert!(crypto_sign("RSA-SHA-256", &oversized_pkcs8, b"msg").is_err());
        assert!(key_material_to_jwk("private", "RSA", "SHA256", &oversized_pkcs8).is_err());

        let oversized_spki = vec![0x30u8; MAX_RSA_SPKI_DER_BYTES + 1];
        assert!(crypto_verify("RSA-SHA-256", &oversized_spki, &[0u8; 128], b"msg").is_err());
        assert!(key_material_to_jwk("public", "RSA", "SHA256", &oversized_spki).is_err());
    }

    #[test]
    fn parse_aes_mode_accepts_only_explicit_supported_modes_and_paddings() {
        assert_eq!(parse_aes_mode("GCM").unwrap(), (AesMode::Gcm, false));
        assert_eq!(parse_aes_mode("AES-GCM").unwrap(), (AesMode::Gcm, false));
        assert_eq!(parse_aes_mode("AES-128-GCM").unwrap(), (AesMode::Gcm, false));
        assert_eq!(parse_aes_mode("AES-192-GCM").unwrap(), (AesMode::Gcm, false));
        assert_eq!(parse_aes_mode("AES-256-GCM").unwrap(), (AesMode::Gcm, false));
        assert_eq!(parse_aes_mode("AES/GCM/NoPadding").unwrap(), (AesMode::Gcm, true));
        assert_eq!(parse_aes_mode("ECB").unwrap(), (AesMode::Ecb, false));
        assert_eq!(parse_aes_mode("AES-128-ECB-NoPadding").unwrap(), (AesMode::Ecb, true));
        assert_eq!(parse_aes_mode("AES/ECB/PKCS7Padding").unwrap(), (AesMode::Ecb, false));
        assert_eq!(parse_aes_mode("CBC").unwrap(), (AesMode::Cbc, false));
        assert_eq!(parse_aes_mode("AES-192-CBC-PKCS5").unwrap(), (AesMode::Cbc, false));
        assert_eq!(parse_aes_mode("AES-256-CBC-PKCS7").unwrap(), (AesMode::Cbc, false));
        assert_eq!(parse_aes_mode("AES/CBC/PKCS5Padding").unwrap(), (AesMode::Cbc, false));
        assert_eq!(parse_aes_mode("AES-CBC-NoPadding").unwrap(), (AesMode::Cbc, true));

        for bad in [
            "",
            "AES",
            "AES-CTR",
            "AES-CFB",
            "AES-OFB",
            "AES-128-CTR",
            "AES-GCM-PKCS5",
            "AES-GCM-PKCS7",
            "AES/GCM/PKCS5Padding",
            "AES/GCM/PKCS7Padding",
            "AES-CBC-ZeroPadding",
            "AES-CBC-ISO10126",
            "AES-512-CBC",
            "FOO-CBC",
            "CBC-GCM",
        ] {
            assert!(parse_aes_mode(bad).is_err(), "expected Err for AES mode {bad:?}");
        }
        assert!(crypto_aes_encrypt("AES-CTR", &[0u8; 16], &[0u8; 16], b"hi").is_err());
        assert!(crypto_aes_decrypt("AES-CTR", &[0u8; 16], &[0u8; 16], b"hi").is_err());
    }

    #[test]
    fn public_crypto_helpers_enforce_byte_caps() {
        let big_data = vec![0u8; MAX_CRYPTO_DATA_BYTES + 1];
        let big_b64 = "A".repeat(MAX_CODEC_ENCODED_BYTES + 1);
        let big_hmac_key = vec![0u8; MAX_HMAC_KEY_BYTES + 1];
        let big_pbkdf2 = vec![0u8; MAX_PBKDF2_INPUT_BYTES + 1];
        let big_sig = vec![0u8; MAX_SIGNATURE_BYTES + 1];
        let big_jwk = "{}".repeat(MAX_JWK_JSON_BYTES);

        assert!(decode_base64_lenient(&big_b64).is_err());
        assert!(crypto_digest("SHA-256", &big_data).is_err());
        assert!(crypto_hmac("SHA-256", &big_hmac_key, b"x").is_err());
        assert!(crypto_hmac("SHA-256", b"k", &big_data).is_err());
        assert!(crypto_pbkdf2(&big_pbkdf2, b"s", 1, 256, "SHA-256").is_err());
        assert!(crypto_pbkdf2(b"p", &big_pbkdf2, 1, 256, "SHA-256").is_err());
        assert!(crypto_aes_encrypt("AES-CBC", &[0u8; 33], &[0u8; 16], b"x").is_err());
        assert!(crypto_aes_encrypt("AES-CBC", &[0u8; 16], &[0u8; 17], b"x").is_err());
        assert!(crypto_aes_encrypt("AES-CBC", &[0u8; 16], &[0u8; 16], &big_data).is_err());
        assert!(crypto_aes_decrypt("AES-CBC", &[0u8; 16], &[0u8; 16], &big_data).is_err());
        assert!(crypto_sign("RSA-SHA-256", &[0u8; 1], &big_data).is_err());
        assert!(crypto_verify("RSA-SHA-256", &[0u8; 1], &big_sig, b"x").is_err());
        assert!(crypto_verify("RSA-SHA-256", &[0u8; 1], &[0u8; 1], &big_data).is_err());
        assert!(jwk_to_key_material(&big_jwk, "AES-GCM").is_err());
        assert!(key_material_to_jwk("secret", "AES-GCM", "SHA-256", &vec![0u8; MAX_SIGN_KEY_BYTES + 1]).is_err());
    }
}
