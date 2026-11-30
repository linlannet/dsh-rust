//! 模型配置 JSON 持久化：临时文件 + rename 原子写，Unix 下 0600。

use std::io::Write;
use std::path::{Path, PathBuf};

use dsh_domain::{ModelStore, ModelsSnapshot};
use dsh_types::{Error, ErrorCode};

/// JSON 文件模型配置仓库。
#[derive(Debug, Clone)]
pub struct JsonModelStore {
    path: PathBuf,
}

impl JsonModelStore {
    /// 以文件路径构造。
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// 配置文件路径。
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl ModelStore for JsonModelStore {
    fn load(&self) -> Result<Option<ModelsSnapshot>, Error> {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(Error::new(
                    ErrorCode::Internal,
                    format!("读取模型配置失败（{}）：{error}", self.path.display()),
                ));
            }
        };
        serde_json::from_str(&text).map(Some).map_err(|error| {
            Error::new(
                ErrorCode::Internal,
                format!("解析模型配置失败（{}）：{error}", self.path.display()),
            )
        })
    }

    fn save(&self, snapshot: &ModelsSnapshot) -> Result<(), Error> {
        if let Some(parent) = self
            .path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent).map_err(|error| {
                Error::new(
                    ErrorCode::Internal,
                    format!("创建模型配置目录失败（{}）：{error}", parent.display()),
                )
            })?;
        }
        let text = serde_json::to_string_pretty(snapshot).map_err(|error| {
            Error::new(ErrorCode::Internal, format!("序列化模型配置失败：{error}"))
        })?;
        let temp = temp_path(&self.path);
        write_private(&temp, text.as_bytes(), &self.path)?;
        std::fs::rename(&temp, &self.path).map_err(|error| {
            let _ = std::fs::remove_file(&temp);
            Error::new(
                ErrorCode::Internal,
                format!("替换模型配置失败（{}）：{error}", self.path.display()),
            )
        })
    }
}

fn temp_path(path: &Path) -> PathBuf {
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "models.json".to_owned());
    path.with_file_name(format!("{file_name}.tmp"))
}

#[cfg(unix)]
fn write_private(path: &Path, bytes: &[u8], target: &Path) -> Result<(), Error> {
    use std::os::unix::fs::OpenOptionsExt;

    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .map_err(|error| {
            Error::new(
                ErrorCode::Internal,
                format!("写入模型配置失败（{}）：{error}", target.display()),
            )
        })?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|error| {
            Error::new(
                ErrorCode::Internal,
                format!("写入模型配置失败（{}）：{error}", target.display()),
            )
        })
}

#[cfg(not(unix))]
fn write_private(path: &Path, bytes: &[u8], target: &Path) -> Result<(), Error> {
    std::fs::write(path, bytes).map_err(|error| {
        Error::new(
            ErrorCode::Internal,
            format!("写入模型配置失败（{}）：{error}", target.display()),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_domain::ModelChannel;

    fn snapshot() -> ModelsSnapshot {
        ModelsSnapshot {
            version: 2,
            active: Some("a".to_owned()),
            channels: vec![ModelChannel {
                channel_code: "a".to_owned(),
                display_name: "A".to_owned(),
                provider_code: "custom".to_owned(),
                model_code: Some("m".to_owned()),
                base_url: Some("https://api.example.com".to_owned()),
                api_key_ref: Some("sk-test".to_owned()),
                protocol: "openai".to_owned(),
                enabled: true,
                updated_at: "2026-11-30T00:00:00Z".to_owned(),
            }],
        }
    }

    fn temp_dir() -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or_default();
        let dir =
            std::env::temp_dir().join(format!("dsh-model-store-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn missing_file_returns_none() {
        let dir = temp_dir();
        let store = JsonModelStore::new(dir.join("models.json"));
        assert!(store.load().expect("load").is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn save_then_load_round_trips() {
        let dir = temp_dir();
        let store = JsonModelStore::new(dir.join("nested/models.json"));
        store.save(&snapshot()).expect("save");
        assert_eq!(store.load().expect("load"), Some(snapshot()));
        assert!(!dir.join("nested/models.json.tmp").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn corrupt_file_returns_error_without_overwrite() {
        let dir = temp_dir();
        let path = dir.join("models.json");
        std::fs::write(&path, "{not json").expect("seed corrupt");
        let store = JsonModelStore::new(&path);
        let error = store.load().expect_err("corrupt");
        assert_eq!(error.code(), ErrorCode::Internal);
        assert_eq!(
            std::fs::read_to_string(&path).expect("still there"),
            "{not json"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn saved_file_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;

        let dir = temp_dir();
        let path = dir.join("models.json");
        JsonModelStore::new(&path).save(&snapshot()).expect("save");
        let mode = std::fs::metadata(&path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        let _ = std::fs::remove_dir_all(dir);
    }
}
