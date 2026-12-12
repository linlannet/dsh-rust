//! 连接器账号用例：评估目录投影与账号状态机编排。
//!
//! HTTP 层只负责协议转换；连接/回调/刷新/断开的规则全部落在
//! [`dsh_domain::ConnectorAccountService`]，本层只补充**静态评估目录**与
//! 统一错误出口，避免在 `dsh-http` 里写业务分支。

use std::collections::BTreeMap;
use std::sync::Arc;

use dsh_domain::ConnectorAccountService;
use dsh_types::{ConnectorAccountStatus, ConnectorAssessment, Error};

/// 连接器账号用例。
#[derive(Clone)]
pub struct ConnectorAccounts {
    service: Arc<ConnectorAccountService>,
}

impl ConnectorAccounts {
    /// 由领域服务装配。
    pub fn new(service: Arc<ConnectorAccountService>) -> Self {
        Self { service }
    }

    /// 评估目录（静态，顺序与 Java `ConnectorAssessmentCatalog` 逐条一致）。
    pub fn assessments(&self) -> Vec<ConnectorAssessment> {
        assessment_catalog()
    }

    /// 全部已注册 Provider 的账号状态。
    pub async fn accounts(&self) -> Vec<ConnectorAccountStatus> {
        self.service.list_status().await
    }

    /// 单连接器状态（读取时被动刷新已过期授予）。
    pub async fn account(&self, connector_id: &str) -> Result<ConnectorAccountStatus, Error> {
        self.service.status_async(connector_id).await
    }

    /// 发起连接或再次授权。
    pub async fn connect(&self, connector_id: &str) -> Result<ConnectorAccountStatus, Error> {
        self.service.connect(connector_id).await
    }

    /// OAuth 回调换令牌。
    pub async fn complete_authorization(
        &self,
        connector_id: &str,
        code: &str,
        state: &str,
    ) -> Result<ConnectorAccountStatus, Error> {
        self.service
            .complete_authorization(connector_id, code, state)
            .await
    }

    /// 断开并清理本地密文缓存。
    pub async fn disconnect(&self, connector_id: &str) -> Result<ConnectorAccountStatus, Error> {
        self.service.disconnect(connector_id).await
    }

    /// 显式刷新令牌。
    pub async fn refresh(&self, connector_id: &str) -> Result<ConnectorAccountStatus, Error> {
        self.service.refresh(connector_id).await
    }
}

/// 评估目录：与 dsh-java 0.2.3 `ConnectorAssessmentCatalog` 顺序、文案逐条对齐。
///
/// 7 条中 5 条有账号提供方（feishu/wecom/dingtalk 服务端取号，notion/linear OAuth2），
/// 腾讯文档与腾讯会议本版明确「不接入」，仅保留评估说明。
fn assessment_catalog() -> Vec<ConnectorAssessment> {
    vec![
        assessment(
            "feishu",
            "Feishu",
            "lark-cli + 技能",
            "复用现有飞书 REST/WebSocket 接入，账号提供方按端口注册",
            "接入",
            "保留现有 Java 接入，不引入 lark-cli 运行时",
            "feishu",
            ("飞书", "Feishu"),
            (
                ["消息与群组协作", "文档与知识库"],
                [
                    "Messaging and group collaboration",
                    "Docs and knowledge base",
                ],
            ),
        ),
        assessment(
            "wecom",
            "WeCom",
            "CLI 账号套件",
            "企业微信开放平台 REST（应用消息/通讯录）",
            "替代实现",
            "由企业应用配置驱动的 Java REST 账号提供方替代官方 CLI",
            "wecom",
            ("企业微信", "WeCom"),
            (
                ["应用消息", "企业通讯录"],
                ["Application messaging", "Enterprise contacts"],
            ),
        ),
        assessment(
            "dingtalk",
            "DingTalk",
            "dws.exe",
            "钉钉开放平台 REST",
            "替代实现",
            "以 Java REST 账号提供方替代 Windows CLI，不依赖 dws.exe",
            "dingtalk",
            ("钉钉", "DingTalk"),
            (
                ["组织消息", "审批与日程"],
                ["Organization messaging", "Approvals and calendar"],
            ),
        ),
        assessment(
            "notion",
            "Notion",
            "共享 MCP 管理器",
            "复用 HTTP MCP 客户端与通用 OAuth 状态契约",
            "替代实现",
            "由 Notion MCP 账号提供方实现授权、刷新与回调，不新增厂商 SDK",
            "notion",
            ("Notion", "Notion"),
            (
                ["页面与数据库查询", "知识内容同步"],
                ["Page and database queries", "Knowledge synchronization"],
            ),
        ),
        assessment(
            "linear",
            "Linear",
            "共享 MCP 管理器",
            "复用 HTTP MCP 客户端与通用 OAuth 状态契约",
            "替代实现",
            "由 Linear MCP 账号提供方实现授权、刷新与回调，不新增厂商 SDK",
            "linear",
            ("Linear", "Linear"),
            (
                ["议题与项目查询", "研发进度同步"],
                [
                    "Issue and project queries",
                    "Engineering progress synchronization",
                ],
            ),
        ),
        assessment(
            "tencent-docs",
            "Tencent Docs",
            "CLI 账号套件",
            "腾讯文档开放接口能力受限，本版不建立默认提供方",
            "不接入",
            "取得明确的企业开放接口授权后再按 REST 账号端口增量接入",
            "tencent-docs",
            ("腾讯文档", "Tencent Docs"),
            (
                ["文档能力评估", "等待企业接口授权"],
                [
                    "Document capability assessment",
                    "Pending enterprise API access",
                ],
            ),
        ),
        assessment(
            "tencent-meeting",
            "Tencent Meeting",
            "tmeet CLI",
            "腾讯会议 REST 仅面向企业自建应用，本版默认不接入",
            "不接入",
            "具备企业自建应用条件时以 Java REST 账号提供方替代 tmeet",
            "tencent-meeting",
            ("腾讯会议", "Tencent Meeting"),
            (
                ["会议能力评估", "等待企业自建应用"],
                [
                    "Meeting capability assessment",
                    "Pending enterprise application",
                ],
            ),
        ),
    ]
}

#[allow(clippy::too_many_arguments)]
fn assessment(
    connector_id: &str,
    display_name: &str,
    upstream_form: &str,
    java_strategy: &str,
    decision: &str,
    alternative: &str,
    brand_icon: &str,
    names: (&str, &str),
    features: ([&str; 2], [&str; 2]),
) -> ConnectorAssessment {
    let localized_names = BTreeMap::from([
        ("en-US".to_owned(), names.1.to_owned()),
        ("zh-CN".to_owned(), names.0.to_owned()),
    ]);
    let feature_previews = BTreeMap::from([
        (
            "en-US".to_owned(),
            features.1.iter().map(|text| (*text).to_owned()).collect(),
        ),
        (
            "zh-CN".to_owned(),
            features.0.iter().map(|text| (*text).to_owned()).collect(),
        ),
    ]);
    ConnectorAssessment {
        connector_id: connector_id.to_owned(),
        display_name: display_name.to_owned(),
        upstream_form: upstream_form.to_owned(),
        java_strategy: java_strategy.to_owned(),
        decision: decision.to_owned(),
        alternative: alternative.to_owned(),
        brand_icon: brand_icon.to_owned(),
        localized_names,
        feature_previews,
    }
}
