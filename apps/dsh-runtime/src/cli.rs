//! 命令行参数解析（Managed sidecar 接口契约）。
//!
//! 手写解析，不引入 clap 等第三方依赖。解析结果在进入异步运行时之前处理：
//! `--version` / `--help` 直接退出，其余参数转换为 [`config::EnvOverrides`]
//! 交给 `Config::from_env_with` 读取，避免调用 `std::env::set_var`（unsafe）。

use std::path::PathBuf;

/// 解析后的命令行动作。
#[derive(Debug)]
pub enum CliAction {
    /// 打印版本后退出 0。
    PrintVersion,
    /// 打印帮助后退出 0。
    PrintHelp,
    /// 正常启动；携带需覆盖到环境变量的参数。
    Run(Overrides),
}

/// 需要覆盖环境变量的参数（均为 `None` 时不覆盖，回退到现有环境变量）。
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Overrides {
    /// `--bind`：覆盖 `DSH_BIND_ADDR`。
    pub bind: Option<String>,
    /// `--api-key`：覆盖 `DSH_API_KEY`（设置后启用鉴权）。
    pub api_key: Option<String>,
    /// `--data-dir`：数据根目录，展开为 `DSH_DB_PATH` 与 `DSH_PLUGIN_ROOT`。
    pub data_dir: Option<PathBuf>,
}

/// 解析参数；出错返回中文消息。
///
/// 入参迭代器首项为程序名（与 `std::env::args()` 一致），会被跳过。
pub fn parse<I>(args: I) -> Result<CliAction, String>
where
    I: IntoIterator<Item = String>,
{
    let mut iter = args.into_iter();
    let _ = iter.next(); // 跳过程序名
    let mut overrides = Overrides::default();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--version" | "-V" => return Ok(CliAction::PrintVersion),
            "--help" | "-h" => return Ok(CliAction::PrintHelp),
            "--bind" => overrides.bind = Some(take_value(&mut iter, "--bind")?),
            "--api-key" => overrides.api_key = Some(take_value(&mut iter, "--api-key")?),
            "--data-dir" => {
                overrides.data_dir = Some(PathBuf::from(take_value(&mut iter, "--data-dir")?));
            }
            other => return Err(format!("未知参数：{other}（使用 --help 查看用法）")),
        }
    }
    Ok(CliAction::Run(overrides))
}

/// 从迭代器取下一个非标志值；缺失或紧跟另一个 `--` 标志时报错。
fn take_value<I>(iter: &mut I, flag: &str) -> Result<String, String>
where
    I: Iterator<Item = String>,
{
    match iter.next() {
        Some(value) if !value.starts_with("--") => Ok(value),
        _ => Err(format!("参数 {flag} 缺少值")),
    }
}

/// 把 CLI 覆盖项转换为 [`config::EnvOverrides`]，交给 `Config::from_env_with` 读取。
///
/// `--data-dir <dir>` 展开为 `DSH_DB_PATH=<dir>/dsh-rust.db` 与
/// `DSH_PLUGIN_ROOT=<dir>/plugins`；未提供的字段保持 `None`（回退到环境变量）。
impl Overrides {
    pub fn to_config(&self) -> crate::config::EnvOverrides {
        crate::config::EnvOverrides {
            bind_addr: self.bind.clone(),
            api_key: self.api_key.clone(),
            db_path: self.data_dir.as_ref().map(|d| d.join("dsh-rust.db")),
            plugin_root: self.data_dir.as_ref().map(|d| d.join("plugins")),
        }
    }
}

/// `--version` 输出行。
pub fn version_line() -> String {
    format!("dsh-runtime {}", env!("CARGO_PKG_VERSION"))
}

/// `--help` 输出文本。
pub fn help_text() -> String {
    [
        version_line(),
        String::new(),
        "用法：dsh-runtime [选项]".to_string(),
        String::new(),
        "选项：".to_string(),
        "  --version, -V     打印版本并退出".to_string(),
        "  --help, -h        打印本帮助并退出".to_string(),
        "  --bind <addr>     监听地址（覆盖 DSH_BIND_ADDR）".to_string(),
        "  --api-key <key>   API 密钥（覆盖 DSH_API_KEY，启用鉴权）".to_string(),
        "  --data-dir <dir>  数据根目录：DB=<dir>/dsh-rust.db，插件根=<dir>/plugins".to_string(),
        String::new(),
        "其余配置通过环境变量读取，详见 README。".to_string(),
    ]
    .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<String> {
        let mut v = vec!["dsh-runtime".to_string()];
        v.extend(items.iter().map(|s| s.to_string()));
        v
    }

    #[test]
    fn no_args_runs_without_overrides() {
        match parse(args(&[])).unwrap() {
            CliAction::Run(o) => assert_eq!(o, Overrides::default()),
            _ => panic!("expected Run"),
        }
    }

    #[test]
    fn version_flag_wins() {
        assert!(matches!(
            parse(args(&["--version"])).unwrap(),
            CliAction::PrintVersion
        ));
        assert!(matches!(
            parse(args(&["-V", "--bind", "127.0.0.1:0"])).unwrap(),
            CliAction::PrintVersion
        ));
    }

    #[test]
    fn help_flag_wins() {
        assert!(matches!(
            parse(args(&["--help"])).unwrap(),
            CliAction::PrintHelp
        ));
        assert!(matches!(
            parse(args(&["-h"])).unwrap(),
            CliAction::PrintHelp
        ));
    }

    #[test]
    fn all_overrides_parsed() {
        match parse(args(&[
            "--bind",
            "127.0.0.1:9000",
            "--api-key",
            "secret",
            "--data-dir",
            "/tmp/dsh",
        ]))
        .unwrap()
        {
            CliAction::Run(o) => {
                assert_eq!(o.bind.as_deref(), Some("127.0.0.1:9000"));
                assert_eq!(o.api_key.as_deref(), Some("secret"));
                assert_eq!(
                    o.data_dir.as_deref(),
                    Some(std::path::Path::new("/tmp/dsh"))
                );
            }
            _ => panic!("expected Run"),
        }
    }

    #[test]
    fn unknown_arg_errors() {
        let err = parse(args(&["--bogus"])).unwrap_err();
        assert!(err.contains("未知参数"));
    }

    #[test]
    fn missing_value_errors() {
        assert!(parse(args(&["--bind"])).unwrap_err().contains("缺少值"));
        assert!(
            parse(args(&["--bind", "--api-key"]))
                .unwrap_err()
                .contains("缺少值")
        );
    }

    #[test]
    fn version_line_contains_package_version() {
        assert!(version_line().starts_with("dsh-runtime "));
        assert!(version_line().contains(env!("CARGO_PKG_VERSION")));
    }

    #[test]
    fn to_config_expands_data_dir() {
        match parse(args(&[
            "--bind",
            "127.0.0.1:0",
            "--api-key",
            "k",
            "--data-dir",
            "/tmp/dsh-data",
        ]))
        .unwrap()
        {
            CliAction::Run(o) => {
                let c = o.to_config();
                assert_eq!(c.bind_addr.as_deref(), Some("127.0.0.1:0"));
                assert_eq!(c.api_key.as_deref(), Some("k"));
                assert_eq!(
                    c.db_path.as_deref(),
                    Some(std::path::Path::new("/tmp/dsh-data/dsh-rust.db"))
                );
                assert_eq!(
                    c.plugin_root.as_deref(),
                    Some(std::path::Path::new("/tmp/dsh-data/plugins"))
                );
            }
            _ => panic!("expected Run"),
        }
    }

    #[test]
    fn to_config_without_data_dir_leaves_paths_unset() {
        match parse(args(&["--api-key", "k"])).unwrap() {
            CliAction::Run(o) => {
                let c = o.to_config();
                assert_eq!(c.api_key.as_deref(), Some("k"));
                assert!(c.db_path.is_none());
                assert!(c.plugin_root.is_none());
            }
            _ => panic!("expected Run"),
        }
    }
}
