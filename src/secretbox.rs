//! 敏感配置加密存储（secretBox.js 对等）：
//! AES-256-GCM，格式 'enc:v1:' + b64(iv[12]) + ':' + b64(tag[16]) + ':' + b64(ct)；
//! key = scrypt(密钥源, 'oneimg-secret-box', 32)（N=16384, r=8, p=1）；
//! 密钥源：ONEIMG_SECRET_KEY env → settings jwtSecret → JWT_SECRET env。

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Key, Nonce};
use base64::Engine;

use crate::error::ApiError;
use crate::state::AppState;

const MARKER: &str = "enc:v1:";

/// 进程级密钥缓存（Node secretBox.js cachedKey 对等）：按密钥源缓存派生结果。
static KEY_CACHE: std::sync::Mutex<Option<(String, Vec<u8>)>> = std::sync::Mutex::new(None);

fn b64_encode(data: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(data)
}

fn b64_decode(data: &str) -> Result<Vec<u8>, ()> {
    base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|_| ())
}

fn master_key(state: &AppState) -> Result<Vec<u8>, ApiError> {
    // 密钥源优先级：ONEIMG_SECRET_KEY env → settings jwtSecret → JWT_SECRET env
    let source: String = if let Some(k) = &state.config.oneimg_secret_key {
        k.clone()
    } else if let Some(v) = state.db.get_setting("jwtSecret") {
        v.as_str().unwrap_or("").to_string()
    } else if let Some(k) = &state.config.jwt_secret {
        k.clone()
    } else {
        return Err(ApiError::internal("缺少可用的主密钥源"));
    };
    if source.is_empty() {
        return Err(ApiError::internal("缺少可用的主密钥源"));
    }
    {
        let cache = KEY_CACHE.lock().unwrap();
        if let Some((cached_source, key)) = cache.as_ref() {
            if cached_source == &source {
                return Ok(key.clone());
            }
        }
    }
    // scryptSync(source, 'oneimg-secret-box', 32)：Node 默认 N=16384, r=8, p=1
    let mut key = [0u8; 32];
    scrypt::scrypt(
        source.as_bytes(),
        b"oneimg-secret-box",
        &scrypt::Params::new(14, 8, 1, 32).unwrap(),
        &mut key,
    )
    .map_err(|_| ApiError::internal("密钥派生失败"))?;
    let key = key.to_vec();
    *KEY_CACHE.lock().unwrap() = Some((source, key.clone()));
    Ok(key)
}

pub fn encrypt_secret(state: &AppState, plain: &str) -> Result<String, ApiError> {
    if plain.is_empty() {
        return Ok(String::new());
    }
    if plain.starts_with(MARKER) {
        return Ok(plain.to_string()); // 已加密
    }
    let key_bytes = master_key(state)?;
    let key = Key::<Aes256Gcm>::from_slice(&key_bytes);
    let cipher = Aes256Gcm::new(key);
    let mut nonce_bytes = [0u8; 12];
    use rand::RngCore;
    rand::thread_rng().fill_bytes(&mut nonce_bytes);
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ciphertext = cipher
        .encrypt(nonce, plain.as_bytes())
        .map_err(|_| ApiError::internal("加密失败"))?;
    let (ct, tag) = ciphertext.split_at(ciphertext.len() - 16);
    Ok(format!(
        "{}{}:{}:{}",
        MARKER,
        b64_encode(&nonce_bytes),
        b64_encode(tag),
        b64_encode(ct)
    ))
}

pub fn decrypt_secret(state: &AppState, stored: &str) -> Result<String, ApiError> {
    if stored.is_empty() {
        return Ok(String::new());
    }
    if !stored.starts_with(MARKER) {
        return Ok(stored.to_string()); // 兼容明文旧值
    }
    let key_bytes = master_key(state)?;
    let key = Key::<Aes256Gcm>::from_slice(&key_bytes);
    let cipher = Aes256Gcm::new(key);
    let payload = stored[MARKER.len()..].split(':').collect::<Vec<_>>();
    if payload.len() != 3 {
        return Err(ApiError::internal("无法读取已有通知配置，请核对外置密钥"));
    }
    let iv = b64_decode(payload[0])
        .map_err(|_| ApiError::internal("无法读取已有通知配置，请核对外置密钥"))?;
    let tag = b64_decode(payload[1])
        .map_err(|_| ApiError::internal("无法读取已有通知配置，请核对外置密钥"))?;
    let ct = b64_decode(payload[2])
        .map_err(|_| ApiError::internal("无法读取已有通知配置，请核对外置密钥"))?;
    if iv.len() != 12 || tag.len() != 16 {
        return Err(ApiError::internal("无法读取已有通知配置，请核对外置密钥"));
    }
    let mut combined = ct;
    combined.extend_from_slice(&tag);
    let nonce = Nonce::from_slice(&iv);
    let plain = cipher
        .decrypt(nonce, combined.as_ref())
        .map_err(|_| ApiError::internal("无法读取已有通知配置，请核对外置密钥"))?;
    String::from_utf8(plain).map_err(|_| ApiError::internal("无法读取已有通知配置，请核对外置密钥"))
}

/// 脱敏展示：≤4 字符 '****'，否则 '****' + 末 4 位。
pub fn mask_secret(value: &str) -> String {
    if value.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = value.chars().collect();
    if chars.len() <= 4 {
        return "****".to_string();
    }
    format!(
        "****{}",
        chars[chars.len() - 4..].iter().collect::<String>()
    )
}

/// isMaskedSecret：'****' 或 /^\*{4}.{1,4}$/（按 Unicode 字符数计数，支持含中文密钥的掩码；空串不是掩码）。
pub fn is_masked_secret(value: &str) -> bool {
    if value == "****" {
        return true;
    }
    if let Some(rest) = value.strip_prefix("****") {
        let len = rest.chars().count();
        return (1..=4).contains(&len);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_state() -> (tempfile::TempDir, crate::state::AppState) {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::Db::open(dir.path());
        let mut config = crate::config::Config::from_env();
        config.data_root = dir.path().to_path_buf();
        config.jwt_secret = Some("test-secret".into());
        config.oneimg_secret_key = Some("oneimg-test-key".into());
        config.trust_proxy = false;
        (dir, crate::state::AppState::new(config, db))
    }

    #[test]
    fn test_secretbox_roundtrip() {
        let (_dir, state) = test_state();
        let plain = "E2EMask-Test-9999";
        let encrypted = encrypt_secret(&state, plain).unwrap();
        assert!(encrypted.starts_with("enc:v1:"));
        assert!(!encrypted.contains(plain));
        let parts: Vec<&str> = encrypted[MARKER.len()..].split(':').collect();
        assert_eq!(parts.len(), 3, "iv:tag:ct 三段");
        assert_eq!(b64_decode(parts[0]).unwrap().len(), 12, "IV 12 字节");
        assert_eq!(b64_decode(parts[1]).unwrap().len(), 16, "tag 16 字节");
        assert_eq!(
            decrypt_secret(&state, &encrypted).unwrap(),
            plain,
            "解密往返"
        );
        // 明文兼容
        assert_eq!(
            decrypt_secret(&state, "plaintext-value").unwrap(),
            "plaintext-value"
        );
        // 空串
        assert_eq!(encrypt_secret(&state, "").unwrap(), "");
        assert_eq!(decrypt_secret(&state, "").unwrap(), "");
        // 幂等：已加密不再二次加密
        assert_eq!(encrypt_secret(&state, &encrypted).unwrap(), encrypted);
        // 畸形短 IV / 短 tag 返回 Err 而非 panic
        assert!(decrypt_secret(&state, "enc:v1:AAAA:BBBB:CCCC").is_err());
    }

    #[test]
    fn test_secretbox_key_change_fails() {
        let (_dir, state) = test_state();
        let encrypted = encrypt_secret(&state, "topsecret").unwrap();
        let mut config2 = crate::config::Config::from_env();
        let dir = tempfile::tempdir().unwrap();
        config2.data_root = dir.path().to_path_buf();
        config2.jwt_secret = Some("other".into());
        config2.oneimg_secret_key = Some("different-key".into());
        let db2 = crate::db::Db::open(dir.path());
        let state2 = crate::state::AppState::new(config2, db2);
        assert!(
            decrypt_secret(&state2, &encrypted).is_err(),
            "换密钥应解密失败"
        );
    }

    #[test]
    fn test_mask_and_is_masked() {
        assert_eq!(mask_secret(""), "");
        assert_eq!(mask_secret("abc"), "****");
        assert_eq!(mask_secret("abcd"), "****");
        assert_eq!(mask_secret("abcde"), "****bcde");
        assert_eq!(mask_secret("E2EMask-Test-9999"), "****9999");
        assert!(is_masked_secret("****"));
        assert!(is_masked_secret("****9999"));
        assert!(is_masked_secret("****ab"));
        assert!(
            is_masked_secret(&mask_secret("测试密钥一二三四")),
            "中文掩码也应正确识别"
        );
        assert!(!is_masked_secret(""));
        assert!(!is_masked_secret("abcde"));
        assert!(!is_masked_secret("*********")); // 9 星不是（JS: \*{4}.{1,4} 共 5-8 字符）
    }
}
