//! AES-256-GCM 加密的进程内令牌缓存。
//!
//! 与 dsh-java 0.2.3 `EncryptedConnectorTokenCache` 对齐：Map 中只保存
//! `Base64URL(nonce || ciphertext)`，AAD 绑定 connectorId；未配置密钥时使用随机
//! 会话密钥，因此令牌不会跨进程恢复。令牌明文只在加解密瞬间存在于栈上。

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aes_gcm::aead::{Aead, AeadCore, KeyInit, OsRng, Payload};
use aes_gcm::{Aes256Gcm, Key, Nonce};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use dsh_domain::{ConnectorTokenCache, ConnectorTokenGrant};
use dsh_types::{Error, ErrorCode};

/// 单个令牌的最大字节数（64 KiB）。
const MAX_TOKEN_BYTES: usize = 64 * 1024;

/// 密文令牌缓存。
pub struct AesGcmTokenCache {
    cipher: Aes256Gcm,
    entries: Mutex<HashMap<String, String>>,
}

impl AesGcmTokenCache {
    /// 由 Base64/Base64URL 编码的 256 位密钥构造；`None` 时生成随机会话密钥。
    pub fn from_key(encoded: Option<&str>) -> Result<Self, String> {
        let key_bytes = match encoded.map(str::trim).filter(|value| !value.is_empty()) {
            None => Aes256Gcm::generate_key(OsRng).to_vec(),
            Some(value) => decode_key(value)?,
        };
        Ok(Self {
            cipher: Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&key_bytes)),
            entries: Mutex::new(HashMap::new()),
        })
    }

    /// 使用随机会话密钥。
    pub fn generated() -> Self {
        Self::from_key(None).expect("随机 AES-256 密钥始终有效")
    }

    fn encrypt(&self, connector_id: &str, plaintext: &[u8]) -> Result<String, Error> {
        let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
        let ciphertext = self
            .cipher
            .encrypt(
                &nonce,
                Payload {
                    msg: plaintext,
                    aad: connector_id.as_bytes(),
                },
            )
            .map_err(|_| cache_error("connector token encryption failed"))?;
        let mut payload = nonce.to_vec();
        payload.extend_from_slice(&ciphertext);
        Ok(URL_SAFE_NO_PAD.encode(payload))
    }

    fn decrypt(&self, connector_id: &str, encoded: &str) -> Result<Vec<u8>, Error> {
        let payload = URL_SAFE_NO_PAD
            .decode(encoded)
            .map_err(|_| cache_error("connector token cache entry is invalid"))?;
        if payload.len() <= 12 + 16 {
            return Err(cache_error("connector token cache entry is invalid"));
        }
        let (nonce, ciphertext) = payload.split_at(12);
        self.cipher
            .decrypt(
                Nonce::from_slice(nonce),
                Payload {
                    msg: ciphertext,
                    aad: connector_id.as_bytes(),
                },
            )
            .map_err(|_| cache_error("connector token cache entry cannot be decrypted"))
    }
}

impl ConnectorTokenCache for AesGcmTokenCache {
    fn save(&self, connector_id: &str, grant: ConnectorTokenGrant) -> Result<(), Error> {
        let connector_id = require_connector_id(connector_id)?;
        let plaintext = serialize(&grant)?;
        let encrypted = self.encrypt(connector_id, &plaintext)?;
        self.entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(connector_id.to_owned(), encrypted);
        Ok(())
    }

    fn find(&self, connector_id: &str) -> Result<Option<ConnectorTokenGrant>, Error> {
        let connector_id = require_connector_id(connector_id)?;
        let entry = self
            .entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(connector_id)
            .cloned();
        let Some(entry) = entry else {
            return Ok(None);
        };
        let plaintext = self.decrypt(connector_id, &entry)?;
        deserialize(&plaintext).map(Some)
    }

    fn remove(&self, connector_id: &str) -> Result<(), Error> {
        let connector_id = require_connector_id(connector_id)?;
        self.entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(connector_id);
        Ok(())
    }
}

/// 明文布局：`access_len(u32) access refresh_len(u32) refresh expires_at_ms(i64)`；
/// `refresh_len = 0` 表示无刷新令牌，`expires_at_ms = i64::MIN` 表示无到期时间。
fn serialize(grant: &ConnectorTokenGrant) -> Result<Vec<u8>, Error> {
    let access = grant.access_token().as_bytes();
    let refresh = grant.refresh_token().unwrap_or_default().as_bytes();
    if access.len() > MAX_TOKEN_BYTES || refresh.len() > MAX_TOKEN_BYTES {
        return Err(cache_error("connector token exceeds 64 KiB"));
    }
    let mut buffer = Vec::with_capacity(12 + access.len() + refresh.len());
    buffer.extend_from_slice(&(access.len() as u32).to_be_bytes());
    buffer.extend_from_slice(access);
    buffer.extend_from_slice(&(refresh.len() as u32).to_be_bytes());
    buffer.extend_from_slice(refresh);
    buffer.extend_from_slice(&expires_at_millis(grant.expires_at()).to_be_bytes());
    Ok(buffer)
}

fn deserialize(plaintext: &[u8]) -> Result<ConnectorTokenGrant, Error> {
    let mut cursor = 0usize;
    let access = read_bytes(plaintext, &mut cursor, false)?;
    let refresh = read_bytes(plaintext, &mut cursor, true)?;
    if plaintext.len() < cursor + 8 {
        return Err(cache_error("connector token cache entry is truncated"));
    }
    let mut millis = [0u8; 8];
    millis.copy_from_slice(&plaintext[cursor..cursor + 8]);
    cursor += 8;
    if cursor != plaintext.len() {
        return Err(cache_error("connector token cache entry has trailing data"));
    }
    let access = String::from_utf8(access)
        .map_err(|_| cache_error("connector token cache entry is invalid"))?;
    let refresh = if refresh.is_empty() {
        None
    } else {
        Some(
            String::from_utf8(refresh)
                .map_err(|_| cache_error("connector token cache entry is invalid"))?,
        )
    };
    let expires_at_ms = i64::from_be_bytes(millis);
    Ok(grant_from_parts(access, refresh, expires_at_ms))
}

fn read_bytes(plaintext: &[u8], cursor: &mut usize, nullable: bool) -> Result<Vec<u8>, Error> {
    if plaintext.len() < *cursor + 4 {
        return Err(cache_error("connector token cache entry is truncated"));
    }
    let mut length = [0u8; 4];
    length.copy_from_slice(&plaintext[*cursor..*cursor + 4]);
    *cursor += 4;
    let length = u32::from_be_bytes(length) as usize;
    if (!nullable && length == 0) || length > MAX_TOKEN_BYTES || plaintext.len() < *cursor + length
    {
        return Err(cache_error(
            "connector token cache entry has invalid token length",
        ));
    }
    let value = plaintext[*cursor..*cursor + length].to_vec();
    *cursor += length;
    Ok(value)
}

/// 由毫秒到期时间重建授予（保留绝对时间，保证过期判定与写入前一致）。
fn grant_from_parts(
    access: String,
    refresh: Option<String>,
    expires_at_ms: i64,
) -> ConnectorTokenGrant {
    let expires_at = if expires_at_ms == i64::MIN {
        None
    } else {
        let millis = u64::try_from(expires_at_ms).unwrap_or_default();
        Some(UNIX_EPOCH + Duration::from_millis(millis))
    };
    ConnectorTokenGrant::from_expiry(access, refresh, expires_at)
}

fn expires_at_millis(expires_at: Option<SystemTime>) -> i64 {
    match expires_at {
        None => i64::MIN,
        Some(time) => {
            let elapsed = time.duration_since(UNIX_EPOCH).unwrap_or(Duration::ZERO);
            i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
        }
    }
}

fn require_connector_id(connector_id: &str) -> Result<&str, Error> {
    if connector_id.trim().is_empty() {
        return Err(Error::new(
            ErrorCode::InvalidRequest,
            "connectorId must not be blank",
        ));
    }
    Ok(connector_id)
}

fn decode_key(encoded: &str) -> Result<Vec<u8>, String> {
    let decoded = URL_SAFE_NO_PAD
        .decode(encoded)
        .or_else(|_| STANDARD.decode(encoded))
        .map_err(|_| "DSH_CONNECTOR_TOKEN_KEY 不是合法的 Base64 编码".to_owned())?;
    if decoded.len() != 32 {
        return Err("DSH_CONNECTOR_TOKEN_KEY 必须是 Base64 编码的 256 位 AES 密钥".to_owned());
    }
    Ok(decoded)
}

fn cache_error(message: &str) -> Error {
    Error::new(ErrorCode::Internal, message.to_owned())
}
