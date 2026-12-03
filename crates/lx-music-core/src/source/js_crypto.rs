//! Host side of `lx.utils.crypto` / `lx.utils.zlib`.
//!
//! Everything crosses the JS boundary as base64 (hashes as hex) so the bridge
//! only ever deals in plain strings.

use aes::cipher::{block_padding::Pkcs7, BlockEncryptMut, KeyInit, KeyIvInit};
use anyhow::{anyhow, bail, Result};
use base64::Engine as _;
use std::io::Write;

fn b64_decode(text: &str) -> Result<Vec<u8>> {
    base64::engine::general_purpose::STANDARD
        .decode(text)
        .map_err(|e| anyhow!("base64 解码失败: {e}"))
}

fn b64_encode(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

pub fn hash(algo: &str, data_b64: &str) -> Result<String> {
    let data = b64_decode(data_b64)?;
    let hex = match algo.to_ascii_lowercase().as_str() {
        "md5" => {
            use md5::Digest;
            hex::encode(md5::Md5::digest(&data))
        }
        "sha1" => {
            use sha1::Digest;
            hex::encode(sha1::Sha1::digest(&data))
        }
        "sha256" => {
            use sha2::Digest;
            hex::encode(sha2::Sha256::digest(&data))
        }
        "sha512" => {
            use sha2::Digest;
            hex::encode(sha2::Sha512::digest(&data))
        }
        other => bail!("不支持的哈希算法: {other}"),
    };
    Ok(hex)
}

macro_rules! cbc_encrypt {
    ($cipher:ty, $key:expr, $iv:expr, $data:expr) => {{
        type Enc = cbc::Encryptor<$cipher>;
        Enc::new_from_slices($key, $iv)
            .map_err(|_| anyhow!("AES 密钥或 IV 长度不正确"))?
            .encrypt_padded_vec_mut::<Pkcs7>($data)
    }};
}

macro_rules! ecb_encrypt {
    ($cipher:ty, $key:expr, $data:expr) => {{
        type Enc = ecb::Encryptor<$cipher>;
        Enc::new_from_slice($key)
            .map_err(|_| anyhow!("AES 密钥长度不正确"))?
            .encrypt_padded_vec_mut::<Pkcs7>($data)
    }};
}

pub fn aes_encrypt(data_b64: &str, mode: &str, key_b64: &str, iv_b64: &str) -> Result<String> {
    let data = b64_decode(data_b64)?;
    let key = b64_decode(key_b64)?;
    let iv = b64_decode(iv_b64)?;
    let mode = mode.to_ascii_lowercase();
    let out = match mode.as_str() {
        "aes-128-cbc" => cbc_encrypt!(aes::Aes128, &key, &iv, &data),
        "aes-192-cbc" => cbc_encrypt!(aes::Aes192, &key, &iv, &data),
        "aes-256-cbc" => cbc_encrypt!(aes::Aes256, &key, &iv, &data),
        "aes-128-ecb" => ecb_encrypt!(aes::Aes128, &key, &data),
        "aes-192-ecb" => ecb_encrypt!(aes::Aes192, &key, &data),
        "aes-256-ecb" => ecb_encrypt!(aes::Aes256, &key, &data),
        other => bail!("不支持的加密模式: {other}"),
    };
    Ok(b64_encode(&out))
}

/// Mirrors the desktop helper: zero-pad on the left to the modulus size and run
/// the raw RSA primitive (node's `RSA_NO_PADDING`).
pub fn rsa_encrypt(data_b64: &str, pem: &str) -> Result<String> {
    use rsa::traits::PublicKeyParts;
    use rsa::{pkcs1::DecodeRsaPublicKey, pkcs8::DecodePublicKey, BigUint, RsaPublicKey};

    let data = b64_decode(data_b64)?;
    anyhow::ensure!(pem.len() <= 16 * 1024, "RSA 公钥过长");
    let key = RsaPublicKey::from_public_key_pem(pem.trim())
        .or_else(|_| RsaPublicKey::from_pkcs1_pem(pem.trim()))
        .map_err(|e| anyhow!("RSA 公钥解析失败: {e}"))?;
    let size = key.size();
    anyhow::ensure!(size <= 1024 && key.e().bits() <= 32, "RSA 公钥超出计算限制");
    if data.len() > size {
        bail!("RSA 数据长度超过密钥长度");
    }
    let mut padded = vec![0u8; size - data.len()];
    padded.extend_from_slice(&data);

    let m = BigUint::from_bytes_be(&padded);
    anyhow::ensure!(&m < key.n(), "RSA 数据必须小于模数");
    let c = m.modpow(key.e(), key.n());
    let raw = c.to_bytes_be();
    let mut out = vec![0u8; size.saturating_sub(raw.len())];
    out.extend_from_slice(&raw);
    Ok(b64_encode(&out))
}

pub fn random_bytes(size: i64) -> Result<String> {
    let size = size.clamp(0, 4096) as usize;
    let mut buf = vec![0u8; size];
    getrandom::getrandom(&mut buf).map_err(|e| anyhow!("随机数生成失败: {e}"))?;
    Ok(b64_encode(&buf))
}

pub fn zlib(op: &str, data_b64: &str) -> Result<String> {
    use flate2::read::{DeflateDecoder, GzDecoder, ZlibDecoder};
    use flate2::write::{DeflateEncoder, GzEncoder, ZlibEncoder};
    use flate2::Compression;

    let data = b64_decode(data_b64)?;
    let out = match op {
        "inflate" => bounded_inflate(ZlibDecoder::new(data.as_slice()))?,
        "deflate" => {
            let mut w = ZlibEncoder::new(Vec::new(), Compression::default());
            w.write_all(&data)?;
            w.finish()?
        }
        "gunzip" => bounded_inflate(GzDecoder::new(data.as_slice()))?,
        "gzip" => {
            let mut w = GzEncoder::new(Vec::new(), Compression::default());
            w.write_all(&data)?;
            w.finish()?
        }
        "inflate-raw" => bounded_inflate(DeflateDecoder::new(data.as_slice()))?,
        "deflate-raw" => {
            let mut w = DeflateEncoder::new(Vec::new(), Compression::default());
            w.write_all(&data)?;
            w.finish()?
        }
        other => bail!("不支持的压缩操作: {other}"),
    };
    Ok(b64_encode(&out))
}

fn bounded_inflate(reader: impl std::io::Read) -> Result<Vec<u8>> {
    use std::io::Read;
    const LIMIT: u64 = 2 * 1024 * 1024;
    let mut output = Vec::new();
    reader.take(LIMIT + 1).read_to_end(&mut output)?;
    if output.len() as u64 > LIMIT {
        bail!("解压结果超过 2 MiB 限制");
    }
    Ok(output)
}
