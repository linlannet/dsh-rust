//! 运行期模型设置：渠道增删改、激活切换与动态模型端口。
//!
//! [`ModelRuntime`] 自身实现 [`ModelPort`]，`step` 每次读取当前生效模型后调用，
//! 因此激活/保存后新的一步立即生效；在途 run 可能在步骤之间切换模型。

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use dsh_domain::{
    BoxFuture, ModelChannel, ModelFactory, ModelPort, ModelRequest, ModelStep, ModelStore,
    ModelsSnapshot,
};
use dsh_types::{Error, ErrorCode, now_rfc3339};

/// 已生成渠道编码的进程内序号，避免同一毫秒内重复。
static CHANNEL_SEQ: AtomicU64 = AtomicU64::new(0);

/// 保存模型渠道的输入。
#[derive(Debug, Clone, Default)]
pub struct SaveModelInput {
    /// 渠道编码；空表示新增并由服务端生成。
    pub channel_code: Option<String>,
    /// 用户可见名称（必填）。
    pub display_name: String,
    /// 供应商编码，缺省 `custom`。
    pub provider_code: Option<String>,
    /// 模型编码。
    pub model_code: Option<String>,
    /// 上游基址。
    pub base_url: Option<String>,
    /// API Key（明文）。
    pub api_key_ref: Option<String>,
    /// 协议编码，缺省 `openai`。
    pub protocol: Option<String>,
    /// 是否启用。
    pub enabled: bool,
}

/// 运行时模型设置。
pub struct ModelRuntime {
    factory: Arc<dyn ModelFactory>,
    store: Arc<dyn ModelStore>,
    inner: RwLock<Inner>,
    /// 串行化写操作，保证「构建 → 落盘 → 提交内存」原子。
    write: Mutex<()>,
}

struct Inner {
    version: u32,
    channels: Vec<ModelChannel>,
    active: Option<String>,
    model: Arc<dyn ModelPort>,
}

impl ModelRuntime {
    /// 首次装配：优先加载持久化快照；文件缺失时用 `seed` 并以内存态启动后落盘；
    /// 文件损坏时只告警，用 `seed` 内存态且不覆盖原文件。
    ///
    /// 加载后会修复 `active`：指向不存在或未启用渠道时回落到首个启用渠道；
    /// 无法构建生效模型时 `active` 置空并改用不可用模型（保证服务可启动）。
    pub fn bootstrap(
        factory: Arc<dyn ModelFactory>,
        store: Arc<dyn ModelStore>,
        seed: Vec<ModelChannel>,
    ) -> Self {
        let (mut snapshot, persist) = match store.load() {
            Ok(Some(snapshot)) => (snapshot, false),
            Ok(None) => (
                ModelsSnapshot {
                    version: 1,
                    active: None,
                    channels: seed,
                },
                true,
            ),
            Err(error) => {
                tracing::warn!(%error, "加载模型配置失败，使用启动参数内存态且不覆盖原文件");
                (
                    ModelsSnapshot {
                        version: 1,
                        active: None,
                        channels: seed,
                    },
                    false,
                )
            }
        };

        let candidate = reconcile_active(&snapshot.channels, snapshot.active.as_deref());
        let (active, model) = match candidate
            .as_deref()
            .and_then(|code| find_channel(&snapshot.channels, code))
        {
            Some(channel) => match factory.build(channel) {
                Ok(model) => (Some(channel.channel_code.clone()), model),
                Err(error) => {
                    tracing::warn!(
                        channel = %channel.channel_code,
                        %error,
                        "生效模型渠道构建失败，运行期模型不可用"
                    );
                    (None, unavailable_model())
                }
            },
            None => (None, unavailable_model()),
        };
        snapshot.active = active.clone();

        if persist {
            if let Err(error) = store.save(&snapshot) {
                tracing::warn!(%error, "写入初始模型配置失败");
            }
        }

        Self {
            factory,
            store,
            inner: RwLock::new(Inner {
                version: snapshot.version,
                channels: snapshot.channels,
                active,
                model,
            }),
            write: Mutex::new(()),
        }
    }

    /// 全量渠道（含 `active/enabled/updatedAt`），保持插入顺序。
    pub fn list(&self) -> Vec<ModelChannel> {
        self.read_inner().channels.clone()
    }

    /// 运行时可展示渠道：仅启用且 `modelCode` 非空。
    pub fn available(&self) -> Vec<ModelChannel> {
        self.read_inner()
            .channels
            .iter()
            .filter(|channel| channel.enabled && channel.has_model_code())
            .cloned()
            .collect()
    }

    /// 当前生效渠道编码。
    pub fn active_code(&self) -> Option<String> {
        self.read_inner().active.clone()
    }

    /// 新增或更新渠道。
    pub fn save(&self, input: SaveModelInput) -> Result<ModelChannel, Error> {
        let _guard = self.lock_write();
        let display_name = input.display_name.trim();
        if display_name.is_empty() {
            return Err(Error::new(
                ErrorCode::InvalidRequest,
                "displayName must not be blank",
            ));
        }
        let channel_code = match input.channel_code.as_deref().map(str::trim) {
            Some(code) if !code.is_empty() => code.to_owned(),
            _ => generate_channel_code(display_name),
        };
        let channel = ModelChannel {
            channel_code: channel_code.clone(),
            display_name: display_name.to_owned(),
            provider_code: text_or(input.provider_code.as_deref(), "custom"),
            model_code: optional_text(input.model_code.as_deref()),
            base_url: optional_text(input.base_url.as_deref()),
            api_key_ref: optional_text(input.api_key_ref.as_deref()),
            protocol: text_or(input.protocol.as_deref(), "openai"),
            enabled: input.enabled,
            updated_at: now_rfc3339(),
        };

        let previous_active = self.read_inner().active.clone();
        let mut channels = self.read_inner().channels.clone();
        match channels
            .iter()
            .position(|item| item.channel_code == channel_code)
        {
            Some(index) => channels[index] = channel.clone(),
            None => channels.push(channel.clone()),
        }

        let was_active = previous_active.as_deref() == Some(channel_code.as_str());
        let mut active = previous_active;
        if was_active && !channel.enabled {
            active = None;
        }
        if active.is_none() && channel.enabled {
            active = Some(channel_code.clone());
        }
        if active.is_none() && was_active {
            active = first_enabled(&channels);
        }

        let model = match active
            .as_deref()
            .and_then(|code| find_channel(&channels, code))
        {
            Some(target) => self.factory.build(target)?,
            None => unavailable_model(),
        };

        self.commit(active, channels, model)?;
        Ok(channel)
    }

    /// 切换当前生效渠道；不存在或未启用返回 `InvalidRequest`。
    pub fn activate(&self, channel_code: &str) -> Result<ModelChannel, Error> {
        let _guard = self.lock_write();
        let channels = self.read_inner().channels.clone();
        let channel = find_channel(&channels, channel_code)
            .cloned()
            .ok_or_else(|| {
                Error::new(
                    ErrorCode::InvalidRequest,
                    format!("model setting not found: channel={channel_code}"),
                )
            })?;
        if !channel.enabled {
            return Err(Error::new(
                ErrorCode::InvalidRequest,
                format!("model setting is disabled: channel={channel_code}"),
            ));
        }
        let model = self.factory.build(&channel)?;
        self.commit(Some(channel.channel_code.clone()), channels, model)?;
        Ok(channel)
    }

    /// 删除渠道；不存在视为幂等成功。删除当前生效渠道后晋升首个启用渠道。
    pub fn delete(&self, channel_code: &str) -> Result<(), Error> {
        let _guard = self.lock_write();
        let mut channels = self.read_inner().channels.clone();
        let before = channels.len();
        channels.retain(|channel| channel.channel_code != channel_code);
        if channels.len() == before {
            return Ok(());
        }

        let previous_active = self.read_inner().active.clone();
        let was_active = previous_active.as_deref() == Some(channel_code);
        let mut active = previous_active;
        let mut model = Arc::clone(&self.read_inner().model);
        if was_active {
            active = first_enabled(&channels);
            model = match active
                .as_deref()
                .and_then(|code| find_channel(&channels, code))
            {
                Some(target) => match self.factory.build(target) {
                    Ok(built) => built,
                    Err(error) => {
                        tracing::warn!(
                            channel = %target.channel_code,
                            %error,
                            "晋升渠道构建失败，运行期模型不可用"
                        );
                        active = None;
                        unavailable_model()
                    }
                },
                None => unavailable_model(),
            };
        }

        self.commit(active, channels, model)
    }

    /// 构建快照、落盘成功后再提交内存；落盘失败保持原状态。
    fn commit(
        &self,
        active: Option<String>,
        channels: Vec<ModelChannel>,
        model: Arc<dyn ModelPort>,
    ) -> Result<(), Error> {
        let version = self.read_inner().version.saturating_add(1);
        let snapshot = ModelsSnapshot {
            version,
            active: active.clone(),
            channels: channels.clone(),
        };
        self.store.save(&snapshot)?;
        let mut inner = self.write_inner();
        inner.version = version;
        inner.channels = channels;
        inner.active = active;
        inner.model = model;
        Ok(())
    }

    fn read_inner(&self) -> std::sync::RwLockReadGuard<'_, Inner> {
        self.inner
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    fn write_inner(&self) -> std::sync::RwLockWriteGuard<'_, Inner> {
        self.inner
            .write()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    fn lock_write(&self) -> std::sync::MutexGuard<'_, ()> {
        self.write
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }
}

impl ModelPort for ModelRuntime {
    fn step<'a>(&'a self, request: ModelRequest) -> BoxFuture<'a, Result<ModelStep, Error>> {
        let model = Arc::clone(&self.read_inner().model);
        Box::pin(async move { model.step(request).await })
    }

    fn name(&self) -> &'static str {
        "dynamic"
    }
}

/// 无可用渠道时返回 `Unavailable`，避免调用方拿到空模型。
struct UnavailableModel;

impl ModelPort for UnavailableModel {
    fn step<'a>(&'a self, _request: ModelRequest) -> BoxFuture<'a, Result<ModelStep, Error>> {
        Box::pin(async move {
            Err(Error::new(
                ErrorCode::Unavailable,
                "no active model channel is available",
            ))
        })
    }

    fn name(&self) -> &'static str {
        "unavailable"
    }
}

fn unavailable_model() -> Arc<dyn ModelPort> {
    Arc::new(UnavailableModel)
}

/// 找出可生效渠道：优先保留持久化的 active（存在且启用），否则取首个启用渠道。
fn reconcile_active(channels: &[ModelChannel], persisted: Option<&str>) -> Option<String> {
    if let Some(code) = persisted {
        if channels
            .iter()
            .any(|channel| channel.channel_code == code && channel.enabled)
        {
            return Some(code.to_owned());
        }
    }
    first_enabled(channels)
}

fn first_enabled(channels: &[ModelChannel]) -> Option<String> {
    channels
        .iter()
        .find(|channel| channel.enabled)
        .map(|channel| channel.channel_code.clone())
}

fn find_channel<'a>(channels: &'a [ModelChannel], code: &str) -> Option<&'a ModelChannel> {
    channels.iter().find(|channel| channel.channel_code == code)
}

/// 生成 `channel-<毫秒时间戳>-<32 位短哈希>`；无 uuid 依赖。
fn generate_channel_code(display_name: &str) -> String {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or_default();
    let seq = CHANNEL_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut hasher = DefaultHasher::new();
    display_name.hash(&mut hasher);
    millis.hash(&mut hasher);
    seq.hash(&mut hasher);
    let hash = hasher.finish();
    format!("channel-{millis}-{:08x}", hash as u32)
}

fn text_or(value: Option<&str>, default: &str) -> String {
    match value.map(str::trim).filter(|text| !text.is_empty()) {
        Some(text) => text.to_owned(),
        None => default.to_owned(),
    }
}

fn optional_text(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_domain::{ChatMessage, Role};

    struct TestFactory;

    impl ModelFactory for TestFactory {
        fn build(&self, channel: &ModelChannel) -> Result<Arc<dyn ModelPort>, Error> {
            if channel.api_key_ref.as_deref() == Some("bad") {
                return Err(Error::new(ErrorCode::Unavailable, "upstream build failed"));
            }
            Ok(Arc::new(TestModel {
                model_code: channel.model_code.clone().unwrap_or_default(),
            }))
        }
    }

    struct TestModel {
        model_code: String,
    }

    impl ModelPort for TestModel {
        fn step<'a>(&'a self, _request: ModelRequest) -> BoxFuture<'a, Result<ModelStep, Error>> {
            let delta = self.model_code.clone();
            Box::pin(async move { Ok(ModelStep::Text { delta }) })
        }

        fn name(&self) -> &'static str {
            "test"
        }
    }

    #[derive(Default)]
    struct TestStore {
        state: Arc<Mutex<Option<ModelsSnapshot>>>,
        fail_save: bool,
    }

    impl ModelStore for TestStore {
        fn load(&self) -> Result<Option<ModelsSnapshot>, Error> {
            Ok(self
                .state
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .clone())
        }

        fn save(&self, snapshot: &ModelsSnapshot) -> Result<(), Error> {
            if self.fail_save {
                return Err(Error::new(ErrorCode::Internal, "disk full"));
            }
            *self
                .state
                .lock()
                .unwrap_or_else(|poison| poison.into_inner()) = Some(snapshot.clone());
            Ok(())
        }
    }

    struct BrokenStore;

    impl ModelStore for BrokenStore {
        fn load(&self) -> Result<Option<ModelsSnapshot>, Error> {
            Err(Error::new(ErrorCode::Internal, "corrupt json"))
        }

        fn save(&self, _snapshot: &ModelsSnapshot) -> Result<(), Error> {
            panic!("corrupt config must not be overwritten");
        }
    }

    fn channel(code: &str, enabled: bool, model: Option<&str>) -> ModelChannel {
        ModelChannel {
            channel_code: code.to_owned(),
            display_name: code.to_owned(),
            provider_code: "custom".to_owned(),
            model_code: model.map(str::to_owned),
            base_url: Some("https://example.com".to_owned()),
            api_key_ref: Some("sk-test".to_owned()),
            protocol: "openai".to_owned(),
            enabled,
            updated_at: "2026-11-30T00:00:00Z".to_owned(),
        }
    }

    fn runtime_with(store: Arc<dyn ModelStore>, seed: Vec<ModelChannel>) -> ModelRuntime {
        ModelRuntime::bootstrap(Arc::new(TestFactory), store, seed)
    }

    fn input(code: Option<&str>, enabled: bool) -> SaveModelInput {
        SaveModelInput {
            channel_code: code.map(str::to_owned),
            display_name: "My Model".to_owned(),
            model_code: Some("m1".to_owned()),
            base_url: Some("https://example.com".to_owned()),
            api_key_ref: Some("sk-ok".to_owned()),
            enabled,
            ..Default::default()
        }
    }

    #[test]
    fn save_generates_code_and_defaults_activate_first_channel() {
        let runtime = runtime_with(Arc::new(TestStore::default()), Vec::new());
        let saved = runtime
            .save(input(None, true))
            .expect("save should succeed");
        assert!(saved.channel_code.starts_with("channel-"));
        assert_eq!(saved.provider_code, "custom");
        assert_eq!(saved.protocol, "openai");
        assert_eq!(
            runtime.active_code().as_deref(),
            Some(saved.channel_code.as_str())
        );
        assert_eq!(runtime.list().len(), 1);
    }

    #[test]
    fn second_enabled_channel_does_not_steal_active() {
        let runtime = runtime_with(Arc::new(TestStore::default()), Vec::new());
        runtime.save(input(Some("a"), true)).expect("save a");
        runtime.save(input(Some("b"), true)).expect("save b");
        assert_eq!(runtime.active_code().as_deref(), Some("a"));
    }

    #[test]
    fn disabling_active_promotes_first_enabled() {
        let runtime = runtime_with(Arc::new(TestStore::default()), Vec::new());
        runtime.save(input(Some("a"), true)).expect("save a");
        runtime.save(input(Some("b"), true)).expect("save b");
        runtime.save(input(Some("a"), false)).expect("disable a");
        assert_eq!(runtime.active_code().as_deref(), Some("b"));
    }

    #[test]
    fn activate_rejects_missing_and_disabled() {
        let runtime = runtime_with(Arc::new(TestStore::default()), Vec::new());
        runtime.save(input(Some("a"), false)).expect("save a");
        let missing = runtime.activate("nope").expect_err("missing");
        assert_eq!(missing.code(), ErrorCode::InvalidRequest);
        let disabled = runtime.activate("a").expect_err("disabled");
        assert_eq!(disabled.code(), ErrorCode::InvalidRequest);
    }

    #[test]
    fn delete_active_promotes_and_missing_is_idempotent() {
        let runtime = runtime_with(Arc::new(TestStore::default()), Vec::new());
        runtime.save(input(Some("a"), true)).expect("save a");
        runtime.save(input(Some("b"), true)).expect("save b");
        runtime.delete("a").expect("delete a");
        assert_eq!(runtime.active_code().as_deref(), Some("b"));
        runtime.delete("missing").expect("idempotent delete");
        assert_eq!(runtime.list().len(), 1);
    }

    #[test]
    fn available_filters_disabled_and_empty_model() {
        let runtime = runtime_with(Arc::new(TestStore::default()), Vec::new());
        runtime.save(input(Some("a"), true)).expect("save a");
        runtime.save(input(Some("b"), false)).expect("save b");
        let codes: Vec<String> = runtime
            .available()
            .into_iter()
            .map(|channel| channel.channel_code)
            .collect();
        assert_eq!(codes, vec!["a".to_owned()]);

        let mut empty = input(Some("c"), true);
        empty.model_code = Some("  ".to_owned());
        runtime.save(empty).expect("save c");
        assert!(
            !runtime
                .available()
                .iter()
                .any(|channel| channel.channel_code == "c")
        );
    }

    #[test]
    fn bootstrap_repairs_active_to_first_enabled() {
        let store = TestStore {
            state: Arc::new(Mutex::new(Some(ModelsSnapshot {
                version: 3,
                active: Some("gone".to_owned()),
                channels: vec![channel("a", true, Some("m1")), channel("b", false, None)],
            }))),
            fail_save: false,
        };
        let runtime = runtime_with(Arc::new(store), Vec::new());
        assert_eq!(runtime.active_code().as_deref(), Some("a"));
        assert_eq!(runtime.list().len(), 2);
    }

    #[test]
    fn bootstrap_seeds_and_persists_when_file_missing() {
        let state = Arc::new(Mutex::new(None));
        let store: Arc<dyn ModelStore> = Arc::new(TestStore {
            state: Arc::clone(&state),
            fail_save: false,
        });
        let runtime = runtime_with(store, vec![channel("seed", true, Some("m1"))]);
        assert_eq!(runtime.active_code().as_deref(), Some("seed"));
        let saved = state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
            .expect("seed should be persisted");
        assert_eq!(saved.active.as_deref(), Some("seed"));
        assert_eq!(saved.channels.len(), 1);
    }

    #[test]
    fn bootstrap_keeps_seed_in_memory_when_config_is_corrupt() {
        let runtime = runtime_with(
            Arc::new(BrokenStore),
            vec![channel("seed", true, Some("m1"))],
        );
        assert_eq!(runtime.active_code().as_deref(), Some("seed"));
    }

    #[test]
    fn bootstrap_unavailable_when_active_channel_cannot_build() {
        let mut broken = channel("seed", true, Some("m1"));
        broken.api_key_ref = Some("bad".to_owned());
        let runtime = runtime_with(Arc::new(TestStore::default()), vec![broken]);
        assert_eq!(runtime.active_code(), None);
        let error = block_on(runtime.step(ModelRequest {
            messages: vec![ChatMessage::text(Role::User, "hi")],
            tools: Vec::new(),
        }))
        .expect_err("no active channel");
        assert_eq!(error.code(), ErrorCode::Unavailable);
    }

    #[test]
    fn save_failure_keeps_previous_state() {
        let runtime = runtime_with(Arc::new(TestStore::default()), Vec::new());
        runtime.save(input(Some("a"), true)).expect("save a");
        let mut bad = input(Some("a"), true);
        bad.api_key_ref = Some("bad".to_owned());
        let error = runtime.save(bad).expect_err("build failure");
        assert_eq!(error.code(), ErrorCode::Unavailable);
        assert_eq!(runtime.list()[0].api_key_ref.as_deref(), Some("sk-ok"));
    }

    #[test]
    fn persist_failure_rolls_back_memory() {
        let runtime = runtime_with(
            Arc::new(TestStore {
                state: Arc::new(Mutex::new(None)),
                fail_save: true,
            }),
            Vec::new(),
        );
        let error = runtime
            .save(input(Some("a"), true))
            .expect_err("save fails");
        assert_eq!(error.code(), ErrorCode::Internal);
        assert!(runtime.list().is_empty());
        assert_eq!(runtime.active_code(), None);
    }

    #[test]
    fn step_uses_new_active_model_after_activate() {
        let runtime = runtime_with(Arc::new(TestStore::default()), Vec::new());
        runtime.save(input(Some("a"), true)).expect("save a");
        let mut second = input(Some("b"), true);
        second.model_code = Some("m2".to_owned());
        runtime.save(second).expect("save b");
        runtime.activate("b").expect("activate b");
        let step = block_on(runtime.step(ModelRequest {
            messages: vec![ChatMessage::text(Role::User, "hi")],
            tools: Vec::new(),
        }))
        .expect("step");
        assert_eq!(
            step,
            ModelStep::Text {
                delta: "m2".to_owned()
            }
        );
    }

    /// 在独立运行时中执行一次 future，供非 async 测试使用。
    fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime")
            .block_on(future)
    }
}
