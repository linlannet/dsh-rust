#!/usr/bin/env node
/**
 * 从路由表生成 OpenAPI 3.1 文档（零依赖）。
 * 用法：node contracts/tools/generate-openapi.mjs [--check]
 * --check 模式：与已提交文件比较，不一致则退出 1（用于 CI）。
 */

import { readFileSync, writeFileSync, existsSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const OUTPUT = join(ROOT, "v1", "openapi.yaml");
const CHECK = process.argv.includes("--check");

const content = `# 生成物，请勿手改。
# 真源为 v1/**/*.schema.json 与下方路由表（contracts/tools/generate-openapi.mjs）。
openapi: 3.1.0
info:
  title: DSH v1 HTTP API
  version: 1.0.0
  description: Generated from schemas and the runtime route table.
paths:
  /health:
    get:
      operationId: health
      description: 健康检查，免鉴权。
      security: []
      responses:
        '200':
          description: Service health
          content:
            application/json:
              schema:
                type: object
                required: [status, version, contractVersion]
                properties:
                  status: { type: string, enum: [ok] }
                  version: { type: string }
                  contractVersion: { type: string }
  /api/agent/message:
    post:
      operationId: agentMessage
      requestBody:
        required: true
        content:
          application/json:
            schema:
              $ref: './http/agent-message.request.schema.json'
      responses:
        '200':
          description: Blocking agent response
          content:
            application/json:
              schema:
                $ref: './http/agent-message.response.schema.json'
        '400': { $ref: '#/components/responses/InvalidRequest' }
        '409': { $ref: '#/components/responses/Conflict' }
        '500': { $ref: '#/components/responses/Internal' }
        '503': { $ref: '#/components/responses/Unavailable' }
        '401': { $ref: '#/components/responses/Unauthorized' }
  /api/agent/stream:
    post:
      operationId: agentStream
      requestBody:
        required: true
        content:
          application/json:
            schema:
              $ref: './http/agent-stream.request.schema.json'
      responses:
        '200':
          description: Server-sent events (chunk, tool_call, done, error)
          content:
            text/event-stream:
              schema:
                type: string
        '400': { $ref: '#/components/responses/InvalidRequest' }
        '401': { $ref: '#/components/responses/Unauthorized' }
  /api/agent/cancel:
    post:
      operationId: agentCancel
      requestBody:
        required: true
        content:
          application/json:
            schema:
              $ref: './http/agent-cancel.request.schema.json'
      responses:
        '200':
          description: Cancel accepted
          content:
            application/json:
              schema:
                type: object
                required: [agentId, status]
                properties:
                  agentId: { $ref: './common/identifiers.schema.json#/$defs/id' }
                  runId: { $ref: './common/identifiers.schema.json#/$defs/id' }
                  status: { type: string }
        '404': { $ref: '#/components/responses/NotFound' }
        '401': { $ref: '#/components/responses/Unauthorized' }
  /api/sessions/{sessionId}/events:
    get:
      operationId: sessionEvents
      description: 按 seq 升序分页读取会话事件，用于回放与差分校验。
      parameters:
        - name: sessionId
          in: path
          required: true
          schema: { $ref: './common/identifiers.schema.json#/$defs/id' }
        - name: afterSeq
          in: query
          required: false
          schema: { type: integer, minimum: 0, default: 0 }
        - name: limit
          in: query
          required: false
          schema: { type: integer, minimum: 1, maximum: 1000, default: 200 }
      responses:
        '200':
          description: Session events ordered by seq
          content:
            application/json:
              schema:
                $ref: './http/session-events.response.schema.json'
        '400': { $ref: '#/components/responses/InvalidRequest' }
        '404': { $ref: '#/components/responses/NotFound' }
        '503': { $ref: '#/components/responses/Unavailable' }
        '401': { $ref: '#/components/responses/Unauthorized' }
  /api/sessions/{sessionId}/export:
    get:
      operationId: sessionExport
      description: 导出会话事件流；format=jsonl（默认）或 text，受租户隔离约束。
      parameters:
        - name: sessionId
          in: path
          required: true
          schema: { $ref: './common/identifiers.schema.json#/$defs/id' }
        - name: format
          in: query
          required: false
          schema: { type: string, enum: [jsonl, text], default: jsonl }
        - name: limit
          in: query
          required: false
          schema: { type: integer, minimum: 1, maximum: 100000, default: 10000 }
      responses:
        '200':
          description: Session event export
          content:
            application/x-ndjson:
              schema: { type: string }
            text/plain:
              schema: { type: string }
        '400': { $ref: '#/components/responses/InvalidRequest' }
        '404': { $ref: '#/components/responses/NotFound' }
        '401': { $ref: '#/components/responses/Unauthorized' }
  /api/audit/sessions:
    get:
      operationId: auditSessions
      description: 只读分页审计视图；按更新时间范围过滤，受租户隔离约束。
      parameters:
        - name: from
          in: query
          required: false
          schema: { type: string, format: date-time }
        - name: to
          in: query
          required: false
          schema: { type: string, format: date-time }
        - name: limit
          in: query
          required: false
          schema: { type: integer, minimum: 1, maximum: 500, default: 50 }
        - name: offset
          in: query
          required: false
          schema: { type: integer, minimum: 0, default: 0 }
      responses:
        '200':
          description: Audit session page
          content:
            application/json:
              schema: { $ref: './http/audit-sessions.response.schema.json' }
        '401': { $ref: '#/components/responses/Unauthorized' }
  /api/harness/console/sessions:
    get:
      operationId: harnessConsoleSessions
      description: 桌面会话列表；统一信封包裹 SessionSummary 数组，空库为 []。
      parameters:
        - name: limit
          in: query
          required: false
          schema: { type: integer, minimum: 1, maximum: 1000, default: 200 }
        - name: offset
          in: query
          required: false
          schema: { type: integer, minimum: 0, default: 0 }
      responses:
        '200':
          description: Session summaries
          content:
            application/json:
              schema: { $ref: './http/desktop/sessions.response.schema.json' }
        '400': { $ref: '#/components/responses/InvalidRequest' }
        '401': { $ref: '#/components/responses/Unauthorized' }
  /api/harness/console/sessions/{sessionId}/messages:
    get:
      operationId: harnessConsoleMessages
      description: 桌面会话历史消息；统一信封包裹 ConversationMessage 数组，未知会话返回 A0404。
      parameters:
        - name: sessionId
          in: path
          required: true
          schema: { $ref: './common/identifiers.schema.json#/$defs/id' }
      responses:
        '200':
          description: Conversation messages
          content:
            application/json:
              schema: { $ref: './http/desktop/messages.response.schema.json' }
        '404': { $ref: '#/components/responses/NotFound' }
        '401': { $ref: '#/components/responses/Unauthorized' }
  /api/agent/{agentId}/cancel:
    post:
      operationId: agentCancelByAgentId
      description: 桌面取消当前 run；经 agentId→runId 映射到 RunRegistry，未命中返回 A0404。
      parameters:
        - name: agentId
          in: path
          required: true
          schema: { $ref: './common/identifiers.schema.json#/$defs/id' }
      responses:
        '200':
          description: 取消已受理；data 为当前状态
          content:
            application/json:
              schema: { $ref: './http/desktop/envelope.schema.json' }
        '404': { $ref: '#/components/responses/NotFound' }
        '401': { $ref: '#/components/responses/Unauthorized' }
  /api/agent/workspaces:
    get:
      operationId: workspaceList
      description: 列出工作区根下的一级目录（桌面数组信封）。
      responses:
        '200':
          description: Workspaces
          content:
            application/json:
              schema: { $ref: './http/desktop/workspaces.response.schema.json' }
    post:
      operationId: workspaceCreate
      description: 在根下创建目录；名称必须是单段路径。
      requestBody:
        required: true
        content:
          application/json:
            schema:
              type: object
              required: [name]
              properties:
                name: { type: string, minLength: 1 }
      responses:
        '200':
          description: Updated workspaces
          content:
            application/json:
              schema: { $ref: './http/desktop/workspaces.response.schema.json' }
        '400': { $ref: '#/components/responses/InvalidRequest' }
  /api/agent/workspaces/{name}:
    patch:
      operationId: workspaceRename
      description: 重命名工作区；名称必须是单段路径。
      parameters: [{ name: name, in: path, required: true, schema: { type: string, minLength: 1 } }]
      requestBody:
        required: true
        content:
          application/json:
            schema:
              type: object
              required: [name]
              properties:
                name: { type: string, minLength: 1 }
      responses:
        '200':
          description: Updated workspaces
          content:
            application/json:
              schema: { $ref: './http/desktop/workspaces.response.schema.json' }
        '400': { $ref: '#/components/responses/InvalidRequest' }
        '404': { $ref: '#/components/responses/NotFound' }
    delete:
      operationId: workspaceDelete
      description: 删除空工作区目录；非空返回 A0409。
      parameters: [{ name: name, in: path, required: true, schema: { type: string, minLength: 1 } }]
      responses:
        '200':
          description: Updated workspaces
          content:
            application/json:
              schema: { $ref: './http/desktop/workspaces.response.schema.json' }
        '404': { $ref: '#/components/responses/NotFound' }
        '409':
          description: Workspace not empty
  /api/harness/settings/models:
    get:
      operationId: settingsModels
      description: 列出全部模型渠道；apiKeyRef 原样回显供编辑。
      responses:
        '200':
          description: Models
          content:
            application/json:
              schema: { $ref: './http/desktop/models.response.schema.json' }
    post:
      operationId: settingsModelsSave
      description: 新增或更新模型渠道；displayName 必填，channelCode 为空时生成；无生效渠道时保存自动激活。
      requestBody:
        required: true
        content:
          application/json:
            schema: { $ref: './http/desktop/model-save.request.schema.json' }
      responses:
        '200':
          description: Saved model setting
          content:
            application/json:
              schema: { $ref: './http/desktop/model-setting.response.schema.json' }
        '400': { $ref: '#/components/responses/InvalidRequest' }
        '500': { $ref: '#/components/responses/Internal' }
        '503': { $ref: '#/components/responses/Unavailable' }
  /api/harness/settings/models/active:
    post:
      operationId: settingsModelsActive
      description: 把指定渠道切换为当前生效模型；不存在或未启用返回 A0400。
      requestBody:
        required: true
        content:
          application/json:
            schema: { $ref: './http/desktop/model-active.request.schema.json' }
      responses:
        '200':
          description: Activated model setting
          content:
            application/json:
              schema: { $ref: './http/desktop/model-setting.response.schema.json' }
        '400': { $ref: '#/components/responses/InvalidRequest' }
        '503': { $ref: '#/components/responses/Unavailable' }
  /api/harness/settings/models/discover:
    post:
      operationId: settingsModelsDiscover
      description: 代理上游模型列表接口，按 openai/anthropic/ollama 协议解析并返回去重升序编码；失败不覆盖已有配置。
      requestBody:
        required: true
        content:
          application/json:
            schema: { $ref: './http/desktop/model-discover.request.schema.json' }
      responses:
        '200':
          description: Discovered model codes
          content:
            application/json:
              schema: { $ref: './http/desktop/model-discovery.response.schema.json' }
        '400': { $ref: '#/components/responses/InvalidRequest' }
        '503': { $ref: '#/components/responses/Unavailable' }
        '504': { $ref: '#/components/responses/Timeout' }
  /api/harness/settings/models/{channelCode}:
    delete:
      operationId: settingsModelDelete
      description: 删除模型渠道；删除当前生效渠道后晋升首个启用渠道，不存在按幂等成功。
      parameters: [{ name: channelCode, in: path, required: true, schema: { type: string, minLength: 1 } }]
      responses:
        '200':
          description: Deleted
          content:
            application/json:
              schema: { $ref: './http/desktop/envelope.schema.json' }
        '500': { $ref: '#/components/responses/Internal' }
  /api/harness/runtime/models:
    get:
      operationId: runtimeModels
      description: 运行时可用模型：仅 enabled 且 modelCode 非空，不含 key/baseUrl。
      responses:
        '200':
          description: Models
          content:
            application/json:
              schema: { $ref: './http/desktop/models.response.schema.json' }
  /api/harness/channels/presets:
    get:
      operationId: channelPresets
      description: 渠道预设；本版为空数组。
      responses:
        '200':
          description: Empty preset list
          content:
            application/json:
              schema: { $ref: './http/desktop/envelope.schema.json' }
  /api/harness/approvals/runtime/pending:
    get:
      operationId: approvalsPending
      description: 待审批列表；本版空数组，P7 接真实逻辑。
      responses:
        '200':
          description: Empty pending approvals
          content:
            application/json:
              schema: { $ref: './http/desktop/envelope.schema.json' }
  /api/harness/questions/runtime/pending:
    get:
      operationId: questionsPending
      description: 待回答问题列表；统一信封包裹 RuntimeQuestion 数组（无待回答为 []）。
      responses:
        '200':
          description: Pending questions
          content:
            application/json:
              schema: { $ref: './http/desktop/questions.response.schema.json' }
        '401': { $ref: '#/components/responses/Unauthorized' }
  /api/harness/config/effective:
    get:
      operationId: harnessConfigEffective
      description: 桌面端 readHealth 轮询目标；返回统一信封，仅需 HTTP 200 且 code=00000。未实现的 /api/harness/** 其余路径命中兜底路由，返回降级响应（x-dsh-degraded:1）或严格模式 404。
      responses:
        '200':
          description: 有效配置（信封包裹，data 为 config-effective）
          content:
            application/json:
              schema: { $ref: './http/desktop/envelope.schema.json' }
        '401': { $ref: '#/components/responses/Unauthorized' }
  /api/harness/plugins/install:
    post:
      operationId: pluginInstall
      description: 安装并激活插件；sourcePath 必须位于 DSH_PLUGIN_ROOT 之内。
      requestBody:
        required: true
        content:
          application/json:
            schema:
              $ref: './http/plugin-install.request.schema.json'
      responses:
        '200':
          description: Plugin installed and activated
          content:
            application/json:
              schema:
                $ref: './http/plugin-status.response.schema.json'
        '400': { $ref: '#/components/responses/InvalidRequest' }
        '503': { $ref: '#/components/responses/Unavailable' }
        '401': { $ref: '#/components/responses/Unauthorized' }
  /api/harness/plugins:
    get:
      operationId: pluginList
      description: 列出插件（0.2.3 起为桌面数组形态；0.2.2 的 {plugins, hostAvailable} 对象已废弃）。宿主不可用返回空数组。
      responses:
        '200':
          description: Desktop plugin list
          content:
            application/json:
              schema: { $ref: './http/desktop/plugins.response.schema.json' }
        '401': { $ref: '#/components/responses/Unauthorized' }
  /api/harness/plugins/activate:
    post:
      operationId: pluginActivate
      description: 安装后激活插件（桌面 activate 映射到宿主 activate）。
      requestBody:
        required: true
        content:
          application/json:
            schema:
              type: object
              required: [pluginId]
              properties:
                pluginId: { type: string, minLength: 1 }
      responses:
        '200':
          description: Activated plugin
          content:
            application/json:
              schema: { $ref: './http/desktop/envelope.schema.json' }
        '400': { $ref: '#/components/responses/InvalidRequest' }
        '401': { $ref: '#/components/responses/Unauthorized' }
        '503': { $ref: '#/components/responses/Unavailable' }
  /api/harness/plugins/{pluginId}/enable:
    post:
      operationId: pluginEnable
      description: 启用插件（等价 activate）。
      parameters: [{ name: pluginId, in: path, required: true, schema: { type: string, minLength: 1 } }]
      responses:
        '200':
          description: Enabled plugin
          content:
            application/json:
              schema: { $ref: './http/desktop/envelope.schema.json' }
        '404': { $ref: '#/components/responses/NotFound' }
        '503': { $ref: '#/components/responses/Unavailable' }
  /api/harness/plugins/{pluginId}/disable:
    post:
      operationId: pluginDisable
      description: 停用插件（等价 deactivate）。
      parameters: [{ name: pluginId, in: path, required: true, schema: { type: string, minLength: 1 } }]
      responses:
        '200':
          description: Disabled plugin
          content:
            application/json:
              schema: { $ref: './http/desktop/envelope.schema.json' }
        '404': { $ref: '#/components/responses/NotFound' }
        '503': { $ref: '#/components/responses/Unavailable' }
  /api/harness/plugins/{pluginId}/reload:
    post:
      operationId: pluginReload
      description: 单插件热重载：停用 → 重新加载清单 → 激活，不重启宿主；需管理 token 或回环访问。
      parameters: [{ name: pluginId, in: path, required: true, schema: { type: string, minLength: 1 } }]
      responses:
        '200':
          description: Reloaded plugin
          content:
            application/json:
              schema: { $ref: './http/desktop/harness-plugin.response.schema.json' }
        '404': { $ref: '#/components/responses/NotFound' }
        '503': { $ref: '#/components/responses/Unavailable' }
        '401': { $ref: '#/components/responses/Unauthorized' }
  /api/harness/plugins/{pluginId}/uninstall:
    post:
      operationId: pluginUninstall
      description: 卸载插件；本版明确返回 A0400。
      parameters: [{ name: pluginId, in: path, required: true, schema: { type: string, minLength: 1 } }]
      responses:
        '400': { $ref: '#/components/responses/InvalidRequest' }
  /api/harness/plugins/analyze-jar:
    post:
      operationId: pluginAnalyzeJar
      description: 上传 JAR 分析；本版明确返回 A0400。
      responses:
        '400': { $ref: '#/components/responses/InvalidRequest' }
  /api/harness/plugins/analyze-maven:
    post:
      operationId: pluginAnalyzeMaven
      description: Maven 坐标分析；本版明确返回 A0400。
      responses:
        '400': { $ref: '#/components/responses/InvalidRequest' }
  /api/harness/plugins/{pluginId}/deactivate:
    post:
      operationId: pluginDeactivate
      description: 停用插件并注销其工具与提示词；重复调用幂等返回当前状态。
      parameters:
        - name: pluginId
          in: path
          required: true
          schema: { type: string, minLength: 1 }
      responses:
        '200':
          description: Plugin deactivated
          content:
            application/json:
              schema:
                $ref: './http/plugin-status.response.schema.json'
        '404': { $ref: '#/components/responses/NotFound' }
        '503': { $ref: '#/components/responses/Unavailable' }
        '401': { $ref: '#/components/responses/Unauthorized' }
  /api/harness/approvals/runtime/pending:
    get:
      operationId: approvalsPending
      description: 待审批列表；统一信封包裹 RuntimeApproval 数组（无待审批为 []）。
      responses:
        '200':
          description: Pending approvals
          content:
            application/json:
              schema: { $ref: './http/desktop/approvals.response.schema.json' }
        '401': { $ref: '#/components/responses/Unauthorized' }
  /api/harness/approvals/runtime/{approvalId}/resolve:
    post:
      operationId: approvalResolve
      description: 桌面端审批决策（ALLOW_ONCE/ALLOW_SESSION/DENY/CANCEL），CANCEL 同时取消运行。
      parameters:
        - name: approvalId
          in: path
          required: true
          schema: { type: string, minLength: 1 }
      requestBody:
        required: true
        content:
          application/json:
            schema:
              type: object
              required: [verdict]
              properties:
                verdict: { type: string, enum: [ALLOW_ONCE, ALLOW_SESSION, DENY, CANCEL] }
                arguments: {}
                reason: { type: string }
      responses:
        '200':
          description: Approval resolved
          content:
            application/json:
              schema: { $ref: './http/desktop/envelope.schema.json' }
        '400': { $ref: '#/components/responses/InvalidRequest' }
        '404': { $ref: '#/components/responses/NotFound' }
        '409': { $ref: '#/components/responses/Conflict' }
        '401': { $ref: '#/components/responses/Unauthorized' }
  /api/harness/approvals/{approvalId}/approve:
    post:
      operationId: approvalApprove
      description: 设计文档路径的批准端点，可携带修改后的参数。
      parameters:
        - name: approvalId
          in: path
          required: true
          schema: { type: string, minLength: 1 }
      requestBody:
        required: false
        content:
          application/json:
            schema:
              type: object
              properties:
                arguments: {}
      responses:
        '200':
          description: Approval approved
          content:
            application/json:
              schema: { $ref: './http/desktop/envelope.schema.json' }
        '400': { $ref: '#/components/responses/InvalidRequest' }
        '404': { $ref: '#/components/responses/NotFound' }
        '409': { $ref: '#/components/responses/Conflict' }
        '401': { $ref: '#/components/responses/Unauthorized' }
  /api/harness/approvals/{approvalId}/reject:
    post:
      operationId: approvalReject
      description: 设计文档路径的拒绝端点。
      parameters:
        - name: approvalId
          in: path
          required: true
          schema: { type: string, minLength: 1 }
      requestBody:
        required: false
        content:
          application/json:
            schema:
              type: object
              properties:
                reason: { type: string }
      responses:
        '200':
          description: Approval rejected
          content:
            application/json:
              schema: { $ref: './http/desktop/envelope.schema.json' }
        '400': { $ref: '#/components/responses/InvalidRequest' }
        '404': { $ref: '#/components/responses/NotFound' }
        '409': { $ref: '#/components/responses/Conflict' }
        '401': { $ref: '#/components/responses/Unauthorized' }
  /api/harness/questions/runtime/{questionId}/answer:
    post:
      operationId: questionAnswer
      description: 桌面端提交问题回答（answers 为每个问题项一条），唤醒挂起的运行。
      parameters:
        - name: questionId
          in: path
          required: true
          schema: { type: string, minLength: 1 }
      requestBody:
        required: true
        content:
          application/json:
            schema: { $ref: './http/desktop/question-answer.request.schema.json' }
      responses:
        '200':
          description: Question answered
          content:
            application/json:
              schema: { $ref: './http/desktop/question-answer.response.schema.json' }
        '400': { $ref: '#/components/responses/InvalidRequest' }
        '404': { $ref: '#/components/responses/NotFound' }
        '409': { $ref: '#/components/responses/Conflict' }
        '401': { $ref: '#/components/responses/Unauthorized' }
  /api/harness/questions/{questionId}/answer:
    post:
      operationId: questionAnswerDesign
      description: 设计文档路径的提交回答端点，与桌面实际路径共用决策逻辑。
      parameters:
        - name: questionId
          in: path
          required: true
          schema: { type: string, minLength: 1 }
      requestBody:
        required: true
        content:
          application/json:
            schema: { $ref: './http/desktop/question-answer.request.schema.json' }
      responses:
        '200':
          description: Question answered
          content:
            application/json:
              schema: { $ref: './http/desktop/question-answer.response.schema.json' }
        '400': { $ref: '#/components/responses/InvalidRequest' }
        '404': { $ref: '#/components/responses/NotFound' }
        '409': { $ref: '#/components/responses/Conflict' }
        '401': { $ref: '#/components/responses/Unauthorized' }
  /api/harness/questions/{questionId}/skip:
    post:
      operationId: questionSkip
      description: 跳过问题；运行按跳过结果继续。
      parameters:
        - name: questionId
          in: path
          required: true
          schema: { type: string, minLength: 1 }
      responses:
        '200':
          description: Question skipped
          content:
            application/json:
              schema: { $ref: './http/desktop/question-answer.response.schema.json' }
        '404': { $ref: '#/components/responses/NotFound' }
        '409': { $ref: '#/components/responses/Conflict' }
        '401': { $ref: '#/components/responses/Unauthorized' }
  /api/harness/settings/policies:
    get:
      operationId: getToolPolicy
      description: 读取当前工具策略（未启用时返回 default allow 空策略）。
      responses:
        '200':
          description: Current tool policy
          content:
            application/json:
              schema: { $ref: './http/desktop/policies.response.schema.json' }
        '401': { $ref: '#/components/responses/Unauthorized' }
    put:
      operationId: putToolPolicy
      description: 替换运行期工具策略；需管理 token 或回环访问。
      requestBody:
        required: true
        content:
          application/json:
            schema: { $ref: './policy/tool-policy.schema.json' }
      responses:
        '200':
          description: Tool policy replaced
          content:
            application/json:
              schema: { $ref: './http/desktop/policies.response.schema.json' }
        '400': { $ref: '#/components/responses/InvalidRequest' }
        '401': { $ref: '#/components/responses/Unauthorized' }
        '503': { $ref: '#/components/responses/Unavailable' }
  /api/harness/settings/api-keys:
    get:
      operationId: apiKeyList
      description: 读取脱敏 API Key 列表；需管理 token 或回环访问，永不回显原始 key。
      responses:
        '200':
          description: Masked API keys
          content:
            application/json:
              schema: { $ref: './http/desktop/api-keys.response.schema.json' }
        '401': { $ref: '#/components/responses/Unauthorized' }
    post:
      operationId: apiKeyAdd
      description: 新增 API Key（key[:tenant] 语义），返回脱敏视图。
      requestBody:
        required: true
        content:
          application/json:
            schema: { $ref: './http/api-key-add.request.schema.json' }
      responses:
        '200':
          description: Added API key
          content:
            application/json:
              schema: { $ref: './http/desktop/api-key.response.schema.json' }
        '400': { $ref: '#/components/responses/InvalidRequest' }
        '401': { $ref: '#/components/responses/Unauthorized' }
    delete:
      operationId: apiKeyRemove
      description: 按指纹删除 API Key；未知指纹返回 A0404。
      requestBody:
        required: true
        content:
          application/json:
            schema: { $ref: './http/api-key-remove.request.schema.json' }
      responses:
        '200':
          description: Removed API key
          content:
            application/json:
              schema: { $ref: './http/desktop/envelope.schema.json' }
        '400': { $ref: '#/components/responses/InvalidRequest' }
        '401': { $ref: '#/components/responses/Unauthorized' }
        '404': { $ref: '#/components/responses/NotFound' }
  /api/harness/connectors/assessments:
    get:
      operationId: connectorAssessments
      description: 连接器评估目录（品牌、多语言名称与功能预览）；静态数据，始终返回 7 条。
      responses:
        '200':
          description: Connector assessments
          content:
            application/json:
              schema: { $ref: './http/desktop/connector-assessments.response.schema.json' }
        '503': { $ref: '#/components/responses/Unavailable' }
        '401': { $ref: '#/components/responses/Unauthorized' }
  /api/harness/connectors/accounts:
    get:
      operationId: connectorAccounts
      description: 已注册 Provider 的账号状态（按 connectorId 升序）；读取时会被动刷新已过期授予，永不返回令牌。
      responses:
        '200':
          description: Connector account statuses
          content:
            application/json:
              schema: { $ref: './http/desktop/connector-accounts.response.schema.json' }
        '503': { $ref: '#/components/responses/Unavailable' }
        '401': { $ref: '#/components/responses/Unauthorized' }
  /api/harness/connectors/accounts/{connectorId}:
    get:
      operationId: connectorAccount
      description: 单连接器账号状态；未注册的 connectorId 返回 A0400。
      parameters: [{ name: connectorId, in: path, required: true, schema: { type: string, minLength: 1 } }]
      responses:
        '200':
          description: Connector account status
          content:
            application/json:
              schema: { $ref: './http/desktop/connector-account.response.schema.json' }
        '400': { $ref: '#/components/responses/InvalidRequest' }
        '503': { $ref: '#/components/responses/Unavailable' }
        '401': { $ref: '#/components/responses/Unauthorized' }
  /api/harness/connectors/accounts/{connectorId}/connect:
    post:
      operationId: connectorConnect
      description: 发起首次连接或再次授权；服务端取号类 Provider 直接返回 CONNECTED，OAuth2 类返回 AUTHORIZATION_REQUIRED 与 authorizationUrl。
      parameters: [{ name: connectorId, in: path, required: true, schema: { type: string, minLength: 1 } }]
      responses:
        '200':
          description: Connector account status
          content:
            application/json:
              schema: { $ref: './http/desktop/connector-account.response.schema.json' }
        '400': { $ref: '#/components/responses/InvalidRequest' }
        '503': { $ref: '#/components/responses/Unavailable' }
        '401': { $ref: '#/components/responses/Unauthorized' }
  /api/harness/connectors/accounts/{connectorId}/oauth/callback:
    get:
      operationId: connectorOAuthCallback
      description: OAuth 回调：免鉴权，交付后端校验一次性 code/state 后换取令牌；失败以 ERROR 状态与分类诊断返回。
      security: []
      parameters:
        - { name: connectorId, in: path, required: true, schema: { type: string, minLength: 1 } }
        - { name: code, in: query, required: true, schema: { type: string, minLength: 1 } }
        - { name: state, in: query, required: true, schema: { type: string, minLength: 1 } }
      responses:
        '200':
          description: Connector account status
          content:
            application/json:
              schema: { $ref: './http/desktop/connector-account.response.schema.json' }
        '400': { $ref: '#/components/responses/InvalidRequest' }
        '503': { $ref: '#/components/responses/Unavailable' }
  /api/harness/connectors/accounts/{connectorId}/disconnect:
    post:
      operationId: connectorDisconnect
      description: 断开并清空本地密文令牌缓存；远端吊销失败不阻断登出。
      parameters: [{ name: connectorId, in: path, required: true, schema: { type: string, minLength: 1 } }]
      responses:
        '200':
          description: Connector account status
          content:
            application/json:
              schema: { $ref: './http/desktop/connector-account.response.schema.json' }
        '400': { $ref: '#/components/responses/InvalidRequest' }
        '503': { $ref: '#/components/responses/Unavailable' }
        '401': { $ref: '#/components/responses/Unauthorized' }
  /api/harness/connectors/accounts/{connectorId}/refresh:
    post:
      operationId: connectorRefresh
      description: 显式刷新令牌；不支持被动刷新的 Provider 返回 ERROR 状态与 REFRESH_UNSUPPORTED 诊断。
      parameters: [{ name: connectorId, in: path, required: true, schema: { type: string, minLength: 1 } }]
      responses:
        '200':
          description: Connector account status
          content:
            application/json:
              schema: { $ref: './http/desktop/connector-account.response.schema.json' }
        '400': { $ref: '#/components/responses/InvalidRequest' }
        '503': { $ref: '#/components/responses/Unavailable' }
        '401': { $ref: '#/components/responses/Unauthorized' }
security:
  - ApiKeyAuth: []
  - BearerAuth: []
components:
  responses:
    InvalidRequest:
      description: Invalid request
      content: { application/json: { schema: { $ref: './common/error.schema.json' } } }
    NotFound:
      description: Not found
      content: { application/json: { schema: { $ref: './common/error.schema.json' } } }
    Conflict:
      description: Conflict
      content: { application/json: { schema: { $ref: './common/error.schema.json' } } }
    Internal:
      description: Internal error
      content: { application/json: { schema: { $ref: './common/error.schema.json' } } }
    Unavailable:
      description: Dependency unavailable
      content: { application/json: { schema: { $ref: './common/error.schema.json' } } }
    Unauthorized:
      description: 缺失或无效的 API Key；鉴权启用时除 /health 外所有端点均需凭证
      content: { application/json: { schema: { $ref: './common/error.schema.json' } } }
    Timeout:
      description: 上游依赖超时
      content: { application/json: { schema: { $ref: './common/error.schema.json' } } }
  securitySchemes:
    ApiKeyAuth:
      type: apiKey
      in: header
      name: X-API-Key
    BearerAuth:
      type: http
      scheme: bearer
`.replace(/\r\n/g, "\n");

if (CHECK) {
  if (!existsSync(OUTPUT)) {
    console.error("openapi.yaml is missing; run node contracts/tools/generate-openapi.mjs");
    process.exit(1);
  }
  // 统一换行符后再比较，避免 Windows 下 core.autocrlf 造成误报。
  const current = readFileSync(OUTPUT, "utf8").replace(/\r\n/g, "\n");
  if (current !== content) {
    console.error("openapi.yaml is stale; run node contracts/tools/generate-openapi.mjs");
    process.exit(1);
  }
  console.log("OK openapi.yaml is up to date");
} else {
  writeFileSync(OUTPUT, content);
  console.log(`wrote ${OUTPUT}`);
}
