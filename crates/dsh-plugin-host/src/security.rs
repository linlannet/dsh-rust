//! 插件安全（P13）：清单签名、权限声明与参数沙箱校验。
//!
//! 设计边界：
//! - 仅校验**清单**（`plugin.json` / `manifest.json`）与声明内容，不做字节码级校验；
//! - 签名算法为 HMAC-SHA256（纯标准库实现，避免新增依赖），签名值覆盖去除
//!   `signature` 字段后的紧凑 JSON；验证密钥来自 `DSH_PLUGIN_VERIFY_KEYS`；
//! - 权限声明按工具名与路径参数做白名单校验；未启用强制模式时保持 0.2.2 行为。

use std::path::{Component, Path, PathBuf};

use dsh_types::{Error, ErrorCode, JsonValue};
use serde::{Deserialize, Serialize};

/// 插件清单。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    /// 声明的插件 ID（可选，用于与安装请求交叉校验）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    /// 声明的插件版本（可选）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_version: Option<String>,
    /// 权限声明；缺失时取最小权限。
    #[serde(default)]
    pub permissions: Permissions,
    /// HMAC-SHA256 十六进制签名。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
}

/// 权限声明。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Permissions {
    /// 允许调用的工具名；`*` 表示全部，空表示全部拒绝。
    #[serde(default)]
    pub tools: Vec<String>,
    /// 允许访问的路径前缀；空表示拒绝所有路径参数。
    #[serde(default)]
    pub paths: Vec<String>,
    /// 是否允许网络访问（仅声明用途，rust 侧不做代理）。
    #[serde(default)]
    pub network: bool,
}

impl Permissions {
    /// 0.2.2 兼容模式：不限制工具与路径。
    pub fn unrestricted() -> Self {
        Self {
            tools: vec!["*".to_owned()],
            paths: vec![std::path::MAIN_SEPARATOR.to_string()],
            network: true,
        }
    }

    /// 是否允许调用指定工具（不含插件前缀）。
    pub fn allows_tool(&self, tool: &str) -> bool {
        self.tools
            .iter()
            .any(|allowed| allowed == "*" || allowed == tool)
    }

    /// 路径是否位于任一允许前缀内。
    pub fn allows_path(&self, path: &Path) -> bool {
        if self.paths.is_empty() {
            return false;
        }
        let candidate = normalize_path(path);
        self.paths.iter().any(|prefix| {
            let prefix = normalize_path(Path::new(prefix));
            candidate.starts_with(&prefix)
        })
    }

    /// 校验工具参数中的路径类字段；非路径参数忽略。
    pub fn validate_arguments(&self, arguments: &JsonValue) -> Result<(), Error> {
        validate_value(self, "", arguments)
    }
}

fn validate_value(permissions: &Permissions, key: &str, value: &JsonValue) -> Result<(), Error> {
    match value {
        JsonValue::String(text) if is_path_key(key) => {
            if permissions.allows_path(Path::new(text)) {
                Ok(())
            } else {
                Err(permission_denied(format!(
                    "path not allowed by manifest permissions: {text}"
                )))
            }
        }
        JsonValue::Object(map) => {
            for (child_key, child) in map {
                validate_value(permissions, child_key, child)?;
            }
            Ok(())
        }
        JsonValue::Array(items) => {
            for item in items {
                validate_value(permissions, key, item)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn is_path_key(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    key.contains("path")
        || matches!(
            key.as_str(),
            "file" | "filename" | "dir" | "directory" | "cwd" | "root"
        )
}

fn permission_denied(message: String) -> Error {
    Error::new(
        ErrorCode::InvalidRequest,
        format!("plugin permission denied: {message}"),
    )
}

/// 从插件来源路径加载清单。
///
/// 查找顺序：
/// 1. 目录：`<dir>/plugin.json`、`<dir>/manifest.json`；
/// 2. 文件：`<file>.manifest.json`、与文件同目录的 `plugin.json`。
///
/// 均不存在时返回 `Ok(None)`（由调用方按配置决定是否拒绝）。
pub fn load_manifest(source: &Path) -> Result<Option<Manifest>, Error> {
    let candidates: Vec<PathBuf> = if source.is_dir() {
        vec![source.join("plugin.json"), source.join("manifest.json")]
    } else {
        let sidecar = PathBuf::from(format!("{}.manifest.json", source.display()));
        let mut candidates = vec![sidecar];
        if let Some(parent) = source.parent() {
            candidates.push(parent.join("plugin.json"));
        }
        candidates
    };
    for path in candidates {
        if !path.is_file() {
            continue;
        }
        let text = std::fs::read_to_string(&path).map_err(|error| {
            Error::new(
                ErrorCode::InvalidRequest,
                format!("读取插件清单失败 {}：{error}", path.display()),
            )
        })?;
        let manifest = serde_json::from_str::<Manifest>(&text).map_err(|error| {
            Error::new(
                ErrorCode::InvalidRequest,
                format!("插件清单格式非法 {}：{error}", path.display()),
            )
        })?;
        return Ok(Some(manifest));
    }
    Ok(None)
}

/// 校验清单签名；`keys` 为共享验证密钥列表（任一匹配即通过）。
pub fn verify_manifest(manifest: &Manifest, keys: &[String]) -> Result<(), Error> {
    let Some(signature) = manifest.signature.as_deref() else {
        return Err(Error::new(
            ErrorCode::InvalidRequest,
            "plugin manifest signature missing",
        ));
    };
    if keys.is_empty() {
        return Err(Error::new(
            ErrorCode::InvalidRequest,
            "no plugin verification keys configured",
        ));
    }
    let expected = hex_decode(signature.trim()).ok_or_else(|| {
        Error::new(
            ErrorCode::InvalidRequest,
            "plugin manifest signature is not valid hex",
        )
    })?;
    let canonical = canonical_payload(manifest)?;
    if keys
        .iter()
        .any(|key| hmac_sha256(key.as_bytes(), canonical.as_bytes()) == expected.as_slice())
    {
        Ok(())
    } else {
        Err(Error::new(
            ErrorCode::InvalidRequest,
            "plugin manifest signature verification failed",
        ))
    }
}

/// 计算清单签名（供工具链/测试使用）：去除 `signature` 后的紧凑 JSON。
pub fn sign_manifest(manifest: &Manifest, key: &str) -> Result<String, Error> {
    let canonical = canonical_payload(manifest)?;
    Ok(hex_encode(&hmac_sha256(
        key.as_bytes(),
        canonical.as_bytes(),
    )))
}

fn canonical_payload(manifest: &Manifest) -> Result<String, Error> {
    let mut value = serde_json::to_value(manifest)
        .map_err(|error| Error::new(ErrorCode::Internal, format!("序列化插件清单失败：{error}")))?;
    if let Some(object) = value.as_object_mut() {
        object.remove("signature");
    }
    serde_json::to_string(&value)
        .map_err(|error| Error::new(ErrorCode::Internal, format!("生成签名载荷失败：{error}")))
}

fn normalize_path(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

fn hex_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(TABLE[(byte >> 4) as usize] as char);
        out.push(TABLE[(byte & 0x0f) as usize] as char);
    }
    out
}

fn hex_decode(value: &str) -> Option<Vec<u8>> {
    if value.len() % 2 != 0 {
        return None;
    }
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks(2) {
        let high = (pair[0] as char).to_digit(16)?;
        let low = (pair[1] as char).to_digit(16)?;
        out.push(((high << 4) | low) as u8);
    }
    Some(out)
}

/// HMAC-SHA256（RFC 2104）。
fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut normalized = [0u8; BLOCK];
    if key.len() > BLOCK {
        normalized[..32].copy_from_slice(&sha256(key));
    } else {
        normalized[..key.len()].copy_from_slice(key);
    }
    let mut inner = Vec::with_capacity(BLOCK + message.len());
    let mut outer = Vec::with_capacity(BLOCK + 32);
    for byte in normalized {
        inner.push(byte ^ 0x36);
    }
    for byte in normalized {
        outer.push(byte ^ 0x5c);
    }
    inner.extend_from_slice(message);
    outer.extend_from_slice(&sha256(&inner));
    sha256(&outer)
}

/// SHA-256（FIPS 180-4）。
fn sha256(data: &[u8]) -> [u8; 32] {
    const INITIAL: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    let mut state = INITIAL;
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut buffer = data.to_vec();
    buffer.push(0x80);
    while buffer.len() % 64 != 56 {
        buffer.push(0);
    }
    buffer.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in buffer.chunks(64) {
        let mut w = [0u32; 64];
        for (index, word) in chunk.chunks(4).enumerate() {
            w[index] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for index in 16..64 {
            let s0 = w[index - 15].rotate_right(7)
                ^ w[index - 15].rotate_right(18)
                ^ (w[index - 15] >> 3);
            let s1 = w[index - 2].rotate_right(17)
                ^ w[index - 2].rotate_right(19)
                ^ (w[index - 2] >> 10);
            w[index] = w[index - 16]
                .wrapping_add(s0)
                .wrapping_add(w[index - 7])
                .wrapping_add(s1);
        }

        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h) = (
            state[0], state[1], state[2], state[3], state[4], state[5], state[6], state[7],
        );
        for index in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[index])
                .wrapping_add(w[index]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
        state[5] = state[5].wrapping_add(f);
        state[6] = state[6].wrapping_add(g);
        state[7] = state[7].wrapping_add(h);
    }

    let mut out = [0u8; 32];
    for (index, word) in state.iter().enumerate() {
        out[index * 4..index * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_known_vectors() {
        assert_eq!(
            hex_encode(&sha256(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hex_encode(&sha256(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn hmac_matches_known_vector() {
        assert_eq!(
            hex_encode(&hmac_sha256(
                b"key",
                b"The quick brown fox jumps over the lazy dog"
            )),
            "f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8"
        );
    }

    #[test]
    fn manifest_signature_round_trip() {
        let mut manifest = Manifest {
            plugin_id: Some("demo".to_owned()),
            plugin_version: Some("1.0.0".to_owned()),
            permissions: Permissions {
                tools: vec!["now".to_owned()],
                paths: vec!["/tmp/work".to_owned()],
                network: false,
            },
            signature: None,
        };
        let signature = sign_manifest(&manifest, "secret-key").expect("sign");
        manifest.signature = Some(signature);
        verify_manifest(&manifest, &["secret-key".to_owned()]).expect("verify");
        let error = verify_manifest(&manifest, &["other-key".to_owned()]).expect_err("bad key");
        assert_eq!(error.code(), ErrorCode::InvalidRequest);

        manifest.plugin_version = Some("1.0.1".to_owned());
        let error =
            verify_manifest(&manifest, &["secret-key".to_owned()]).expect_err("tampered manifest");
        assert!(error.message().contains("verification failed"));
    }

    #[test]
    fn permissions_gate_tools_and_paths() {
        let permissions = Permissions {
            tools: vec!["now".to_owned()],
            paths: vec!["/tmp/work".to_owned()],
            network: false,
        };
        assert!(permissions.allows_tool("now"));
        assert!(!permissions.allows_tool("shell"));
        assert!(permissions.allows_path(Path::new("/tmp/work/a.txt")));
        assert!(!permissions.allows_path(Path::new("/etc/passwd")));

        let arguments = serde_json::json!({"inputPath": "/tmp/work/a.txt"});
        permissions.validate_arguments(&arguments).expect("allowed");
        let denied = serde_json::json!({"path": "/etc/passwd"});
        let error = permissions.validate_arguments(&denied).expect_err("denied");
        assert!(error.message().contains("path not allowed"));
    }

    #[test]
    fn minimal_permissions_deny_everything() {
        let permissions = Permissions::default();
        assert!(!permissions.allows_tool("now"));
        assert!(!permissions.allows_path(Path::new("/tmp/work/a.txt")));
    }

    #[test]
    fn loads_manifest_from_directory_or_sidecar() {
        let root = std::env::temp_dir().join(format!(
            "dsh-plugin-manifest-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&root).expect("root");
        let dir = root.join("plugin-dir");
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(
            dir.join("plugin.json"),
            r#"{"pluginId":"demo","permissions":{"tools":["now"]}}"#,
        )
        .expect("write manifest");
        let manifest = load_manifest(&dir).expect("load").expect("present");
        assert_eq!(manifest.plugin_id.as_deref(), Some("demo"));

        let jar = root.join("demo.jar");
        std::fs::write(&jar, b"jar").expect("jar");
        std::fs::write(
            format!("{}.manifest.json", jar.display()),
            r#"{"signature":"00"}"#,
        )
        .expect("sidecar");
        let manifest = load_manifest(&jar).expect("load").expect("present");
        assert_eq!(manifest.signature.as_deref(), Some("00"));

        let _ = std::fs::remove_dir_all(&root);
    }
}
