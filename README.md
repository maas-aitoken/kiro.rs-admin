# kiro-rs

**该项目基于 [hank9999/kiro.rs](https://github.com/hank9999/kiro.rs) 进行的二次开发**

`kiro-rs` 是一个用 Rust 编写的 Anthropic Messages API 兼容代理。它把
`/v1/messages`、`/v1/models`、`/v1/messages/count_tokens` 等 Anthropic 风格请求转换为 Kiro / Amazon Q 后端请求，并提供一个可选的 Web Admin 面板来管理凭据、客户端 Key、用量、代理池、请求日志和在线更新。

项目当前的核心目标是：让 Claude Code、Anthropic SDK 或其它兼容 Anthropic API 的客户端，通过统一的本地 / 自托管服务访问 Kiro 账号能力，同时在服务端集中处理多凭据、token 刷新、故障转移、用量统计和可观测性。

## 🔎 快速引导

- [声明](#notice)
- [二改说明](#fork-notes)
- [功能](#features)
- [快速开始](#quick-start)
- [调用 API](#api-usage)
- [API 路由](#api-routes)
- [配置](#configuration)
- [凭据](#credentials)
- [模型](#models)
- [Thinking、工具与 WebSearch](#thinking-tools-websearch)
- [图片处理](#images)
- [用量、缓存与日志](#usage-cache-logs)
- [Admin UI](#admin-ui)
- [代理和 Region](#proxy-region)
- [负载均衡与故障转移](#load-balancing-failover)
- [在线更新和发布](#updates-release)
- [开发](#development)
- [目录结构](#project-structure)
- [License](#license)
- [社区支持](#community)
- [致谢](#acknowledgements)

<a id="notice"></a>

## 📚 声明

本项目仅供研究和自用。使用本项目产生的任何后果由使用者自行承担。本项目与 AWS、Kiro、Amazon Q、Anthropic、Claude 等官方实体无关，不代表任何官方立场。

<a id="fork-notes"></a>

## 🧩 二改说明

相较于长秋佬的 kiro-rs-admin 三开，本仓库主要更新内容如下：

- 同步 [ZyphrZero/kiro.rs](https://github.com/ZyphrZero/kiro.rs) 二开上游 `0.6.9` 系列源码，并继续保留 Admin 管理能力。
- 支持企业 SSO / Microsoft Entra ID / Azure AD 的全流程登录。服务无需部署在本机，也可以直接在网页获取第二段 IdP 登录链接；机器无法监听回调端口时，可手动粘贴 Kiro 中间链接生成第二段登录链接。
- 支持更多 JSON 凭据导入格式，已兼容 Kiro Account Manager `1.1.2` / `1.8.3`、Kiro-Go、CLiProxyAPIPlus 等导出格式；导入时会自动归一化 `external_idp` 字段、从 JWT 补全邮箱 / scopes / issuer / token endpoint 等信息。
- 批量导入与 Account Manager 导入入口合并，支持导入时统一配置代理和 RPM；导出支持 Account Manager 嵌套格式与通用 JSON 格式。
- 优化限流时的账号选择。普通 429 默认先在同一凭据上切换 `q` / `runtime` 独立限流端点，仍失败再自动切换凭据，避免账号池充足时仍对同一账号连续重试；同时合并 [GreyGunG/Kiro-RS-Tool](https://github.com/GreyGunG/Kiro-RS-Tool) 的策略设计，可在网页选择 `failover` / `turbo` / `fast` / `balanced` / `steady` / `polite` / `custom` 等 429 重试策略。
- 支持动态模型兼容。原始 rs 主要面向 Claude 系列模型，现在会从 Kiro 拉取账号可用模型列表，并对 `auto`、DeepSeek、MiniMax、GLM、Qwen、Grok、Kimi 等 Kiro 原生模型族做透传兼容，后续同族新模型通常不需要改代码。
- 增强代理设置。全局和单个凭据都可以配置多个代理，提供粘性会话 / 轮询 / 最小负载三种代理负载策略；代理失效时支持自动切换、自动停用和直连兜底。
- 优化并发与故障转移。普通 429 会利用 `q` / `runtime` 两套独立限流桶提高吞吐；凭据级风控冷却状态会在管理页展示。
- 新增凭据测试响应功能，默认用 `claude-sonnet-4-6` 发送 `hello`，也可以先拉取模型列表后按模型单选或多选批量测试，并展示可读的响应片段和耗时。
- 凭据管理页增加隐私模式，默认隐藏邮箱完整信息。
- 加强 Claude Code 工具调用兼容：内置工具做双向字段映射，流式工具参数完整后再输出，减少 `Invalid tool parameters` 和半截 JSON 导致的中断；同时过滤 Kiro 工具 XML 泄漏，并合并官方 thinking 参数与 thinking block 转换。

<a id="features"></a>

## ✨ 功能

- **Anthropic Messages API 兼容**：`/v1/messages`、`/v1/models`、`/v1/messages/count_tokens`。
- **Claude Code 兼容端点**：`/cc/v1/messages`、`/cc/v1/messages/count_tokens`。
- 流式和非流式响应：支持 Anthropic SSE 事件格式。
- **多凭据管理**：OAuth、Builder ID、Social、Enterprise / IdC、企业 SSO（Microsoft Entra ID / Azure AD）、Kiro API Key。
- 自动 token 刷新：支持刷新后回写 `credentials.json`。
- **多凭据调度**：`priority` 固定优先级、`balanced` 均衡分配、`least_conn` 最少在途负载。
- **故障转移**：凭据失败、额度用尽、普通 429 端点 / 凭据切换、账号级 429 风控冷却、token 失效强制刷新。
- **profileArn 策略**：流式端点按账号类型注入真实 ARN 或 Builder ID 占位 ARN；用量类 / 头部类调用跳过占位 ARN。
- **端点抽象**：按凭据选择 `ide` 或 `cli` endpoint，并在普通 429 时利用 `q` / `runtime` 独立限流桶回退。
- **工具调用**：支持 `tool_use` / `tool_result` 配对、工具名缩短与反向映射、Claude Code 内置工具到 Kiro 内置工具的字段映射、流式工具参数累积。
- **Thinking / Reasoning 兼容**：支持 `thinking.type=enabled` / `adaptive`、Claude Code 默认 thinking 请求、Kiro 原生 `reasoningContentEvent` 到 Anthropic thinking / signature / redacted thinking 事件的转换。
- **WebSearch**：支持纯 `web_search` 请求和混合工具场景下的本地 agentic web_search loop。
- **图像处理**：入站图片按环境变量自动缩放 / 重编码，降低 AWS Q 单字段大小限制导致的 400 风险。
- **Prompt cache 计量**：模拟 Anthropic cache_control 的 `cache_creation` / `cache_read` token 统计。
- **用量统计**：按客户端 Key、模型、凭据、日期聚合 input/output/cache token 和 credits。
- **请求链路追踪**：SQLite `traces.db`，记录成功 / 失败请求、尝试链路和错误类型。
- 客户端 Key 分发：Admin 面板生成 `csk_*` Key，支持独立启停和统计。
- **Admin UI**：概览、凭据管理、客户端 Key、分组、请求日志等视图，支持隐私模式、批量导入 / 导出、响应测试、模型拉取、运行时策略配置。
- 代理能力：全局代理、凭据级代理、代理池、健康检查、自动停用、直连兜底、粘性会话 / 轮询 / 最小负载分配。
- **在线更新**：从 GitHub Release / Docker Hub 拉取新版本，支持镜像定时自动更新与手动回退。
- **多平台发布**：GitHub Release 构建 Windows、Linux、macOS 和 Docker Hub 多架构镜像。

<a id="quick-start"></a>

## 🚀 快速开始

本项目从源码构建。前端 Admin UI 会通过 `rust-embed` 嵌入到最终二进制，因此需先构建前端再编译后端。

### 1. 安装 Node.js（已安装可跳过）

```bash
# 下载并安装 nvm
curl -o- https://raw.githubusercontent.com/nvm-sh/nvm/v0.40.3/install.sh | bash
# 代替重启 shell
\. "$HOME/.nvm/nvm.sh"
# 下载并安装 Node.js
nvm install 24
# 验证 Node.js 版本
node -v # 应输出 "v24.17.0"
```

### 2. 安装 Rust（已安装可跳过）

```bash
# 安装 rustup（会自动安装 Rust）
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

按提示输入 `1` 回车，使用默认安装。安装完成后重新加载环境变量（或重开终端）：

```bash
source "$HOME/.cargo/env"
```

### 3. 安装 Bun（已安装可跳过）

```bash
# 使用官方脚本安装 Bun
curl -fsSL https://bun.sh/install | bash

# 重新加载环境变量
source /root/.bashrc
```

### 4. 克隆并构建

```bash
git clone https://github.com/liuran001/kiro.rs-admin
cd kiro.rs-admin/admin-ui
bun install
bun run build
cd ..
cargo build --release
```

### 5. 配置并运行

复制示例配置为 `config.json`，按需修改后运行：

```bash
cp config.example.json config.json
./target/release/kiro-rs
```

首次启动会在工作目录自动生成 `credentials.json`。指定配置文件路径：

```bash
./target/release/kiro-rs --config /path/to/config.json --credentials /path/to/credentials.json
```

访问：

- API: `http://<host>:8990/v1/messages`
- Admin UI: `http://<host>:8990/admin`

测试：

```bash
cargo test
```

<a id="api-usage"></a>

## 调用 API

`/v1` 路由支持 `x-api-key` 和 `Authorization: Bearer` 两种鉴权方式。Key 可以是主 `apiKey`，也可以是 Admin 面板生成的 `csk_*` 客户端 Key。

```bash
curl http://127.0.0.1:8990/v1/messages \
  -H "Content-Type: application/json" \
  -H "x-api-key: sk-kiro-rs-..." \
  -d '{
    "model": "claude-sonnet-4-5-20250929",
    "max_tokens": 1024,
    "stream": true,
    "messages": [
      { "role": "user", "content": "Hello" }
    ]
  }'
```

Claude Code 兼容端点：

```bash
curl http://127.0.0.1:8990/cc/v1/messages \
  -H "Content-Type: application/json" \
  -H "Authorization: Bearer sk-kiro-rs-..." \
  -d '{
    "model": "claude-sonnet-5",
    "max_tokens": 1024,
    "stream": true,
    "messages": [
      { "role": "user", "content": "Hello from Claude Code style endpoint" }
    ]
  }'
```

列出模型：

```bash
curl http://127.0.0.1:8990/v1/models \
  -H "Authorization: Bearer sk-kiro-rs-..."
```

估算 token：

```bash
curl http://127.0.0.1:8990/v1/messages/count_tokens \
  -H "Content-Type: application/json" \
  -H "x-api-key: sk-kiro-rs-..." \
  -d '{
    "model": "claude-sonnet-4-5-20250929",
    "messages": [
      { "role": "user", "content": "Count this." }
    ]
  }'
```

返回给调用方的错误信息（Anthropic / OpenAI 两种接口，含流式错误事件）里出现 `kiro`（不区分大小写）时，整条换成按错误类型给出的通用文案，例如 `Upstream API request failed.`；原始错误只写日志和请求追踪。其它内容原样返回，Admin API 不受影响。

<a id="api-routes"></a>

## API 路由

### Anthropic 兼容

| 方法   | 路径                           | 说明                                                    |
| ------ | ------------------------------ | ------------------------------------------------------- |
| `GET`  | `/v1/models`                   | 返回本服务声明支持的兼容模型列表                        |
| `POST` | `/v1/messages`                 | Anthropic Messages API 兼容入口                         |
| `POST` | `/v1/messages/count_tokens`    | Anthropic count_tokens 兼容入口                         |
| `POST` | `/cc/v1/messages`              | Claude Code 兼容入口，流式实时转发，精确用量在最终 `message_delta` |
| `POST` | `/cc/v1/messages/count_tokens` | Claude Code 兼容 count_tokens                           |

### OpenAI 兼容

在 Anthropic 管线之上提供的 OpenAI 兼容层，方便接入 Codex 及通用 OpenAI SDK 客户端。鉴权与 `/v1/messages` 一致（`Authorization: Bearer <客户端 Key>` 或 `x-api-key`）。

| 方法     | 路径                   | 说明                                                                                              |
| -------- | ---------------------- | ------------------------------------------------------------------------------------------------- |
| `POST`   | `/v1/chat/completions` | Chat Completions（文本 / 工具调用 / 流式 / WebSearch，供通用 OpenAI SDK 客户端）                  |
| `POST`   | `/v1/responses`        | Responses API（Codex 接入的唯一端点；流式 SSE、工具调用、WebSearch、`previous_response_id` 多轮、Remote Compaction v2） |
| `GET`    | `/v1/responses/{id}`   | 获取已存储的 response（`store!=false` 时可用）                                                    |
| `DELETE` | `/v1/responses/{id}`   | 删除已存储的 response                                                                             |

接入 Codex：在 `~/.codex/config.toml` 配一个自定义 provider，`base_url` 指向 `http://<host>:<port>/v1`、`wire_api = "responses"`、`env_key` 填客户端 Key 对应的环境变量。Codex 会向 `base_url` + `/responses` 发起请求。请求里的 `gpt-*` / `o1` / `o3` / `codex` 等模型名会统一映射到默认兼容模型（`claude-sonnet-4.5`），也可直接填 Claude 模型名透传。带 `{"type":"web_search"}` 工具时，服务端内部执行联网搜索并把结果喂回模型合成答案（不向客户端下发原始搜索块）。

Codex 手动执行 `/compact` 或达到上下文阈值时，服务会识别 Responses input 末尾唯一的 `compaction_trigger`，使用 Kiro 生成续接摘要，并按 Remote Compaction v2 协议返回唯一的 `compaction` output item；该摘要会在后续请求中恢复为先前对话上下文。

### Admin

启用 `adminApiKey` 后会挂载：

| 路径                                  | 说明                             |
| ------------------------------------- | -------------------------------- |
| `/admin`                              | 嵌入式 Web 管理界面              |
| `/api/admin/accounts/usage`           | 查询所有 Kiro 账号的最近用量快照，包含账号分组（`groups`）、来源渠道（`sourceChannel`）、RPM 上限（`rpmLimit`，0 表示不限速）和当前请求数（`rpmCurrent`） |
| `/api/admin/credentials`              | 凭据列表、新增、编辑、删除       |
| `/api/admin/credentials/{id}/balance` | 查询单个凭据订阅 / 用量          |
| `/api/admin/credentials/{id}/models`  | 查询该凭据上游实际可用模型       |
| `/api/admin/client-keys`              | 客户端 Key 管理                  |
| `/api/admin/stats/*`                  | 用量统计                         |
| `/api/admin/traces`                   | 请求链路追踪查询                 |
| `/api/admin/proxy-pool`               | 代理池                           |
| `/api/admin/config/*`                 | 运行时配置                       |
| `/api/admin/config/monitor`           | 监控通知配置；`POST /api/admin/config/monitor/test` 发送测试通知 |
| `/api/admin/auth/*`                   | Social / IdC 登录流程            |
| `/api/admin/system/update/*`          | 在线更新、回退、版本检查         |

Admin API 鉴权同样支持：

- `x-api-key: <adminApiKey>`
- `Authorization: Bearer <adminApiKey>`

<a id="configuration"></a>

## ⚙️ 配置

默认配置文件名是 `config.json`。首次启动如果文件不存在，会自动生成最小配置。

### 最小配置

```json
{
  "host": "0.0.0.0",
  "port": 8990,
  "apiKey": "sk-kiro-rs-change-me",
  "adminApiKey": "sk-admin-change-me",
  "region": "us-east-1",
  "tlsBackend": "rustls",
  "defaultEndpoint": "ide"
}
```

### 常用字段

| 字段                              |        默认值 | 说明                                                                                       |
| --------------------------------- | ------------: | ------------------------------------------------------------------------------------------ |
| `host`                            |   `127.0.0.1` | 监听地址。自动生成配置时为 `0.0.0.0`                                                       |
| `port`                            |        `8080` | 监听端口。自动生成配置时为 `8990`                                                          |
| `apiKey`                          |            无 | 主 API Key，调用 `/v1` 和 `/cc/v1` 必填                                                    |
| `adminApiKey`                     |            无 | 设置后启用 `/admin` 和 `/api/admin`                                                        |
| `region`                          |   `us-east-1` | 全局默认 Region                                                                            |
| `authRegion`                      |            无 | token 刷新用 Region，未配置时回退 `region`                                                 |
| `apiRegion`                       |            无 | Kiro API 请求用 Region，未配置时回退 `region`                                              |
| `defaultEndpoint`                 |         `ide` | 凭据未指定 endpoint 时使用的端点                                                           |
| `tlsBackend`                      |      `rustls` | `rustls` 或 `native-tls`                                                                   |
| `upstreamConnectTimeoutSecs`      |          `15` | 与上游 API 建立连接的超时秒数，最小按 1 秒处理 |
| `upstreamReadTimeoutSecs`         |         `120` | 等待上游响应头的最长秒数，超时返回 504 |
| `upstreamStreamIdleTimeoutSecs`   |         `600` | 响应开始后两段数据之间的最长静默秒数。上游生成大段工具参数时不下发数据，调小会让大文件 `write` 断流 |
| `upstreamTotalTimeoutSecs`        |           `0` | 单次上游请求的总时长上限；`0` 表示不设，仍在输出的长回复不会被切断 |
| `proxyUrl`                        |            无 | 全局代理，支持 `http://`、`https://`、`socks5://`                                          |
| `proxyUsername` / `proxyPassword` |            无 | 全局代理认证                                                                               |
| `loadBalancingMode`               |    `priority` | `priority`、`balanced` 或 `least_conn`                                                     |
| `proxyBalancingMode`              |      `sticky` | 多代理候选选择策略：`sticky`、`round_robin` 或 `least_load`                                |
| `accountThrottleFailover`         |        `true` | 账号级 429（`USER_REQUEST_RATE_EXCEEDED` 等 reason 或 suspicious activity 等文案）时是否冷却并切换凭据 |
| `accountThrottleCooldownSecs`     |        `1800` | 账号级风控（suspicious activity）冷却秒数                                                  |
| `accountRateLimitCooldownSecs`    |          `30` | 账号级速率类 429（`USER_REQUEST_RATE_EXCEEDED` 等）冷却秒数，面板显示为「429 冷却」 |
| `accountThrottleMinHits`          |           `1` | 命中窗口内累计多少次账号级 429 才冷却并切换；未达阈值时原号退避重试 |
| `accountThrottleRetryDelayMs`     |         `800` | 未达阈值时原号重试前的退避毫秒数 |
| `accountThrottleHitWindowSecs`    |          `60` | 账号级 429 命中计数窗口秒数 |
| `accountThrottleSkipEndpointFallback` | `false` | 账号级 429 不再用同一凭据沿端点降级链（ide → runtime → codewhisperer → amazonq）重发，直接冷却换号 |
| `accountThrottleKeepStateOnSuccess` | `false` | 成功不清账号级限流状态：账号级 429 之后的备用端点成功不清冷却、命中计数与失败计数，也不绑定会话；请求发出后同凭据又收到账号级 429 时，这次成功不提前解除冷却；命中计数按 `accountThrottleHitWindowSecs` 自然过期 |
| `accountRateLimitEscalationEnabled` | `false` | 速率类冷却逐级加长 |
| `accountRateLimitEscalationWindowSecs` | `1800` | 逐级窗口秒数（1..=86400） |
| `accountRateLimitCooldownMaxSecs` | `1800` | 逐级冷却上限秒数（1..=86400），小于 `accountRateLimitCooldownSecs` 时按后者 |
| `accountRateLimitBreakerEnabled` | `false` | 单凭据 10 分钟内速率类 429 达到阈值即按 `accountThrottleCooldownSecs` 熔断冷却 |
| `accountRateLimitBreakerHits` | `30` | 熔断阈值（1..=10000） |
| `credentialWarmupEnabled` | `false` | 新凭据预热：`createdAt` 不足预热时长的凭据，有效 RPM = `min(rpmLimit, credentialWarmupRpm)` |
| `credentialWarmupHours` | `48` | 预热时长（小时，1..=720） |
| `credentialWarmupRpm` | `20` | 预热期 RPM 上限（1..=100000） |
| `rejectImageCountExceeded` | `false` | 上游返回 `IMAGE_COUNT_EXCEEDED`（请求图片数超过上限）时直接返回 400，不走降级链、不换号、不计入凭据失败；关闭时按普通 429 处理 |
| `modelApi429RetryEnabled`         |        `true` | 非账号级 429（如 `INSUFFICIENT_MODEL_CAPACITY`）是否在网关内重试；关闭后直接返回客户端 |
| `selfHealEnabled`                 |        `true` | 当前请求无可用凭据时，是否恢复因连续失败禁用的凭据 |
| `selfHealMinIntervalSecs`         |         `300` | 同一凭据两次自愈的最小间隔秒数 |
| `selfHealMaxConsecutiveRounds`    |           `5` | 自愈后仍无成功调用的最大连续轮数，`0` 表示不限 |
| `suspendedDetectionEnabled`       |        `true` | 是否识别上游账号封禁（`TEMPORARILY_SUSPENDED` 或 suspended + locked 文案） |
| `suspendedBanKeywords`            |          `[]` | 额外的封禁关键词，大小写不敏感 |
| `sessionAffinityEnabled`          |        `true` | 会话粘性路由：同一 `conversationId` 的后续请求优先沿用上一轮成功的凭据 |
| `sessionAffinityTtlSecs`          |        `3600` | 会话绑定有效期秒数，下限 60 |
| `modelCacheTtlSecs`               |        `3600` | 逐凭据模型列表（`ListAvailableModels`）缓存有效期秒数，用于模型感知路由 |
| `quotaResetRecoveryEnabled`       |       `false` | 月度额度重置后，是否自动恢复因额度用尽（`QuotaExceeded`）而禁用的凭据                      |
| `retryMode`                       |    `failover` | 普通 429 重试策略：`failover`、`turbo`、`fast`、`balanced`、`steady`、`polite` 或 `custom` |
| `retryPolicy`                     |            无 | `retryMode=custom` 时使用的普通 429 自定义策略                                             |
| `toolCompatibilityMode`           | `claude-code` | `claude-code` 启用内置工具双向映射；`raw` 保留旧的 schema 透传行为                         |
| `extractThinking`                 |        `true` | 非流式响应是否把旧 `<thinking>` 文本提取成 thinking block                                  |
| `traceEnabled`                    |        `true` | 是否写入 `traces.db`                                                                       |
| `traceRetentionDays`              |           `7` | trace 保留天数                                                                             |
| `usageLogRetentionDays`           |          `31` | `usage_log.*.jsonl` 保留天数                                                               |
| `countTokensApiUrl`               |            无 | 外部 count_tokens API 地址                                                                 |
| `countTokensApiKey`               |            无 | 外部 count_tokens API Key                                                                  |
| `countTokensAuthType`             |   `x-api-key` | `x-api-key` 或 `bearer`                                                                    |
| `githubToken`                     |            无 | 在线更新访问 GitHub API 时使用，降低 rate limit 风险                                       |
| `updateAutoApply`                 |       `false` | 是否每天自动检查并应用新版本                                                               |
| `updateAutoApplyTime`             |       `03:00` | 自动更新时间，本地时区 `HH:MM`                                                             |

<a id="credentials"></a>

## 🔐 凭据

默认凭据文件名是 `credentials.json`。推荐通过 Admin UI 添加、登录和重登凭据；直接编辑文件时建议使用数组格式。

```json
[
  {
    "id": 1,
    "refreshToken": "xxx",
    "expiresAt": "2026-12-31T00:00:00Z",
    "authMethod": "idc",
    "provider": "BuilderId",
    "clientId": "xxx",
    "clientSecret": "xxx",
    "priority": 0
  }
]
```

### 支持的凭据类型

#### Builder ID / IdC

```json
{
  "refreshToken": "xxx",
  "expiresAt": "2026-12-31T00:00:00Z",
  "authMethod": "idc",
  "provider": "BuilderId",
  "clientId": "xxx",
  "clientSecret": "xxx"
}
```

#### Enterprise IAM Identity Center

```json
{
  "refreshToken": "xxx",
  "expiresAt": "2026-12-31T00:00:00Z",
  "authMethod": "idc",
  "provider": "Enterprise",
  "startUrl": "https://example.awsapps.com/start",
  "region": "us-east-1",
  "clientId": "xxx",
  "clientSecret": "xxx"
}
```

Enterprise / IdC 账号在流式调用前会按需调用 `ListAvailableProfiles` 解析真实 `profileArn`，成功后写回凭据。纯 Builder ID/free 账号没有 Enterprise profile 时，会回退到官方 IDE 使用的 Builder ID 占位 ARN，以避免流式端点缺少 `profileArn` 返回 400。

#### Social 登录

```json
{
  "refreshToken": "xxx",
  "expiresAt": "2026-12-31T00:00:00Z",
  "authMethod": "social",
  "provider": "Github"
}
```

`provider` 可为 `Github` 或 `Google`。Social 登录会使用固定 Social profile ARN。

#### 企业 SSO（Microsoft 365 / Entra ID / Azure AD）

```json
{
  "refreshToken": "xxx",
  "accessToken": "xxx",
  "expiresAt": "2026-12-31T00:00:00Z",
  "authMethod": "external_idp",
  "provider": "AzureAD",
  "clientId": "11111111-2222-3333-4444-555555555555",
  "tokenEndpoint": "https://login.microsoftonline.com/<tenant>/oauth2/v2.0/token",
  "issuerUrl": "https://login.microsoftonline.com/<tenant>/v2.0",
  "scopes": "openid profile offline_access <resource-scope>"
}
```

适用于 Microsoft 365 / Entra ID / Azure AD 企业租户账号（既不是 AWS Builder ID 也不是 IAM Identity Center）。Token 刷新走 IdP 的 OAuth2 `refresh_token` grant（公共客户端，表单编码，无 `clientSecret`）：`clientId` 与 `tokenEndpoint` 必填，`scopes` 需含 `offline_access` 才能拿到 refresh token。数据面与 Profile 请求会自动携带 `TokenType: EXTERNAL_IDP` 头，真实 `profileArn` 由 `ListAvailableProfiles` 懒解析回填。

Admin UI 支持完整网页登录流程：先打开 Kiro portal，收到企业 SSO 中间链接后生成第二段 IdP 授权链接，并在页面显式展示链接和复制按钮，方便复制到其它浏览器 / 机器完成登录。若服务所在机器无法监听或访问 IdP 回调端口，也可以手动粘贴中间链接，让服务只负责生成第二段登录链接。

`authMethod` 除 `external_idp` 外也接受 `azuread` / `azure` / `entra` / `microsoft` / `m365` 等别名（统一归一化）；未写 `authMethod` 但带 `tokenEndpoint` 时会自动判定为 `external_idp`。出于防 SSRF / refresh token 外泄考虑，`tokenEndpoint`（及 `issuerUrl`）必须为 `https` 且 host 命中允许列表（`*.microsoftonline.com` / `.us` / `.cn`），否则拒绝导入。

导入时如果缺少 `scopes` / `issuerUrl` / `tokenEndpoint`，会优先从 `accessToken` 的 JWT claims、旧 KAM `userId`、issuer URL 等位置推导；`scopes` 中的 `codewhisperer:*` 会自动补成 `api://<clientId>/codewhisperer:*` 并保留 `offline_access`。

> 企业 SSO 逻辑参考 [Kiro-Go](https://github.com/ngh1105/Kiro-Go) / [Quorinex/Kiro-Go#131](https://github.com/Quorinex/Kiro-Go/pull/131)，并合并了 [doitcan-oiu/kiro.rs-admin](https://github.com/doitcan-oiu/kiro.rs-admin) 对无 `clientSecret` 企业 SSO JSON 的处理思路。

#### Kiro API Key

```json
{
  "kiroApiKey": "ksk_xxx",
  "authMethod": "api_key",
  "endpoint": "cli"
}
```

也可以通过环境变量临时注入最高优先级 API Key 凭据：

```bash
KIRO_API_KEY=ksk_xxx ./kiro-rs
```

### 凭据字段

| 字段                                     | 说明                                                                                                                                     |
| ---------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------- |
| `id`                                     | 凭据 ID，Admin 管理时自动分配                                                                                                            |
| `refreshToken` / `accessToken`           | OAuth token                                                                                                                              |
| `expiresAt`                              | RFC3339 过期时间                                                                                                                         |
| `authMethod`                             | `idc`、`social`、`external_idp`、`api_key`。旧值 `builder-id`、`iam` 会规范化为 `idc`；`azuread` / `entra` 等别名归一化为 `external_idp` |
| `provider`                               | `BuilderId`、`Enterprise`、`Github`、`Google`、`IAM_SSO`、`AzureAD` 等                                                                   |
| `clientId` / `clientSecret`              | IdC 刷新 token 所需 OIDC client；`external_idp` 仅需 `clientId`（公共客户端，无 `clientSecret`）                                         |
| `startUrl`                               | Enterprise IAM Identity Center Start URL                                                                                                 |
| `tokenEndpoint` / `issuerUrl` / `scopes` | 企业 SSO（Entra ID / Azure AD）专用：IdP 刷新端点 / OIDC issuer（备注）/ 已授权 scope（需含 `offline_access`）                           |
| `profileArn`                             | 真实 profile ARN 或已知固定 ARN；通常由程序维护                                                                                          |
| `priority`                               | 数字越小优先级越高                                                                                                                       |
| `region`                                 | 凭据级 Region，兼容旧配置                                                                                                                |
| `authRegion`                             | 凭据级 token 刷新 Region                                                                                                                 |
| `apiRegion`                              | 凭据级 API 请求 Region                                                                                                                   |
| `machineId`                              | 凭据级 machine id，未填时自动派生                                                                                                        |
| `email` / `subscriptionTitle`            | Admin 查询后回填的展示信息                                                                                                               |
| `proxyUrl`                               | 凭据级代理；可用逗号、空白或换行配置多个候选；填 `direct` 表示绕过全局代理                                                               |
| `proxyUsername` / `proxyPassword`        | 凭据级代理认证                                                                                                                           |
| `rpmLimit`                               | 凭据级每分钟请求限制，`0` 表示不限制；批量导入时可统一覆盖                                                                               |
| `disabled`                               | 是否禁用                                                                                                                                 |
| `kiroApiKey`                             | `ksk_*` Kiro API Key                                                                                                                     |
| `endpoint`                               | `ide` 或 `cli`，未填使用 `config.defaultEndpoint`                                                                                        |

### 导入 / 导出格式

Admin UI 的批量导入和 Account Manager 导入已经合并为同一个入口，支持粘贴或上传以下格式：

- Kiro Account Manager `1.1.2` 旧格式和 `1.8.3` 新格式。
- Kiro-Go / CLiProxyAPIPlus 等扁平 JSON 格式，包括 `access_token`、`refresh_token`、`auth_method`、`profile_arn`、`token_endpoint` 等 snake_case 字段。
- 本项目原生 `credentials.json` 数组格式，兼容 camelCase / snake_case 混用字段。

导入时可统一覆盖代理和 `rpmLimit`，也会自动从 JWT 的 `preferred_username` / `email` / `upn` 补全邮箱。导出支持 Account Manager 嵌套格式和通用 JSON 格式，便于在其它工具之间迁移。

<a id="models"></a>

## 模型

`GET /v1/models` 自动同步 Kiro `ListAvailableModels`（取第一个查询成功的可用凭据，进程内缓存 10 分钟）：

- 上游返回的 Claude 模型会把带点的版本号转成短横线形式，如 `claude-opus-5.5` → `claude-opus-5-5`，并补充对应 `-thinking` 变体；请求时会自动映射回上游 ID
- 下方内置列表中的别名仅在其映射目标出现在上游列表时保留
- 上游查询失败时沿用上次缓存；从未成功时回退到下方内置列表
- 每个模型条目除 `context_window`、`max_tokens` 外，还会带上上游声明的计费与推理信息（上游未提供时字段省略）：`rate_multiplier`（计费倍率）、`rate_unit`（计费单位，如 `Credit`）、`supported_efforts`（可用的 `output_config.effort` 档位）。Admin 的可用模型接口对应字段为 `rateMultiplier`、`rateUnit`、`supportedEfforts`

真实可用性仍取决于上游账号订阅；Admin 的“凭据模型”会实时调用 Kiro `ListAvailableModels` 查询单个凭据实际可用模型列表，响应测试也可以直接使用这份列表。

内置列表包含常见 Claude 别名和 Kiro 原生模型：

- `auto`
- `claude-sonnet-5` / `claude-sonnet-5-thinking`
- `claude-opus-5.5` / `claude-opus-5.5-thinking`
- `claude-opus-5-5`、`claude-sonnet-5-5`、`claude-haiku-5-5` 及对应 `-thinking`
- `claude-opus-5` / `claude-opus-5-thinking`
- `claude-opus-4.8`、`claude-opus-4.7`、`claude-opus-4.6`、`claude-opus-4.5`
- `claude-sonnet-4.6`、`claude-sonnet-4.5`、`claude-sonnet-4`
- `claude-haiku-4.5`
- 兼容旧 Anthropic 风格别名：`claude-fable-5`、`claude-opus-4-8`、`claude-opus-4-5-20251101`、`claude-sonnet-4-5-20250929`、`claude-haiku-4-5-20251001` 及对应 `-thinking`
- `deepseek-3.2`
- `minimax-m2.5` / `minimax-m2.1`
- `glm-5`
- `qwen3-coder-next`
- `grok-4.7`
- `kimi-k3`

模型映射策略：

| 请求模型                                              | 上游模型                                       |
| ----------------------------------------------------- | ---------------------------------------------- |
| `auto`                                                | `auto`                                         |
| `deepseek-*`                                          | 原样透传                                       |
| `minimax-*`                                           | 原样透传                                       |
| `glm-*`                                               | 原样透传                                       |
| `qwen*`                                               | 原样透传                                       |
| `grok-*`                                              | 原样透传                                       |
| `kimi-*`                                              | 原样透传                                       |
| `claude-<family>-<major>-<minor>`                     | 自动归一化为 `claude-<family>-<major>.<minor>` |
| `fable`（任意）                                       | `claude-fable-5`                               |
| `sonnet` + `5`（`sonnet-5` / `sonnet5` / `sonnet.5`） | `claude-sonnet-5`                              |
| `sonnet` + `4-6` / `4.6`                              | `claude-sonnet-4.6`                            |
| `sonnet` + `4-5` / `4.5`                              | `claude-sonnet-4.5`                            |
| `opus` + `5-5` / `5.5`                                | `claude-opus-5.5`                              |
| `opus` + `4-8` / `4.8`                                | `claude-opus-4.8`                              |
| `opus` + `4-7` / `4.7`                                | `claude-opus-4.7`                              |
| `opus` + `4-6` / `4.6`                                | `claude-opus-4.6`                              |
| `opus` + `4-5` / `4.5`                                | `claude-opus-4.5`                              |
| 任意 `haiku`                                          | `claude-haiku-4.5`                             |

未命中显式规则的模型会去掉 `-thinking` 后缀后透传给上游，避免 Kiro 新模型发布后必须立即改代码；是否真正可用由 Kiro 返回结果决定。

上下文窗口估算：

- `auto`、`claude-sonnet-4.6+`、`claude-sonnet-5`、`claude-opus-4.6+`、`claude-fable-5`：`1_000_000`
- `deepseek-*`：`164_000`
- `minimax-*`：`196_000`
- `qwen*`：`256_000`
- `grok-*`：`500_000`
- `kimi-*`：`1_000_000`
- `glm-*`：`200_000`
- 其它 Claude / 未知模型：默认按 `200_000` 估算

<a id="thinking-tools-websearch"></a>

## Thinking、工具与 WebSearch

### Thinking

客户端可以显式发送 Anthropic `thinking` 字段，也可以直接使用带 `-thinking` 后缀的模型名。Claude Code 当前也可能在普通模型名下默认发送 `thinking.type=enabled`；服务端会按请求体实际 thinking 配置处理，不依赖模型名是否带后缀。

普通 thinking：

```json
{
  "model": "claude-sonnet-5-thinking",
  "max_tokens": 4096,
  "thinking": {
    "type": "enabled",
    "budget_tokens": 20000
  },
  "messages": [{ "role": "user", "content": "推理一下这个问题" }]
}
```

`budget_tokens` 会限制在 `24576` 以内。

模型名带 `-thinking` 后缀时会自动覆写 thinking 配置：

- Opus 4.6：`thinking.type=adaptive`，并默认设置 `output_config.effort=high`。
- 其它 thinking 模型：`thinking.type=enabled`，`budget_tokens=20000`。

Adaptive thinking：

```json
{
  "model": "claude-opus-4-6-thinking",
  "max_tokens": 4096,
  "thinking": {
    "type": "adaptive"
  },
  "output_config": {
    "effort": "high"
  },
  "messages": [{ "role": "user", "content": "给出完整分析" }]
}
```

`additionalModelRequestFields.output_config` 是 Kiro 上游的窄兼容字段。当前只会在已知可接受该字段的 Opus 4.6 adaptive thinking 路径上传递；Sonnet 4.5 / 4.8、Opus 4.6 非 adaptive thinking 等路径会跳过该字段，避免上游返回 `additionalModelRequestFields is not supported for this model`。`effort` 会先归一化大小写和空格；已知 4.5 / 4.6 系列不接受 `xhigh`，会降级为最接近的 `high`；Opus 4.7 / 4.8、Fable 5、Mythos 5 会保留 `xhigh`；其它未知模型的已知 effort 值也会保持原样，避免维护一张容易过期的模型白名单；未知 effort 值会回退到 `high`。

Kiro 上游可能返回原生 `reasoningContentEvent`。`kiro-rs` 会把它转换为 Anthropic 兼容内容：

- `text` → 流式 `thinking_delta`，非流式 `thinking` block。
- 非空 `signature` → 流式 `signature_delta`，非流式 `thinking.signature`；值会原样透传。
- 上游没有提供 `signature` 时省略该字段，不伪造 Anthropic thinking 签名。
- `redactedContent` → `redacted_thinking` block。
- 如果当前请求没有启用 thinking，明文 reasoning 会降级为普通 text；签名和 redacted 内容不会输出。

非流式响应优先使用原生 reasoning 事件；只有没有原生 reasoning 时，才回退到旧的 `<thinking>...</thinking>` 文本提取路径。

回退路径下 thinking 与正文的边界靠带内标签判定，两条路径的语义有已知差异：

- **非流式**取**最后一个**满足条件（未被引号包裹、后跟 `\n\n`）的 `</thinking>`。
  上游在 thinking 结束后不会再产生结束标签，所以最后一个候选才是真实边界。
  因此 thinking 内部裸提及 `</thinking>` 不会导致截断。
- **流式**只能取**第一个**满足条件的候选。收到第一个候选时无法预知后面是否还有第二个，
  要判定就必须缓冲到流结束，那会牺牲 thinking 的增量输出。
  所以流式下若 thinking 内部出现裸的 `</thinking>` 且其后恰好跟 `\n\n`，
  仍会在该提及处提前切分，剩余 thinking 连同一个字面标签进入正文。

上游下发原生 `reasoningContentEvent` 时两条路径都不做带内边界解析，不受此差异影响。

Kiro 历史消息只支持单一的 `content` 字符串，因此回放历史 assistant 消息时仍需要使用
`<thinking>...</thinking>` 带内边界。为避免内容中的字面标签与边界冲突，载荷按以下可逆约定编码。

编码（从左到右单次扫描，规则互不重入）：

1. 字面 `<thinking>` 编码为 `&lt;thinking&gt;`。
2. 字面 `</thinking>` 编码为 `&lt;/thinking&gt;`。
3. `&` **仅当**它是 `&lt;thinking&gt;`、`&lt;/thinking&gt;` 或 `&amp;` 的起始时，编码为 `&amp;`。
   其余 `&` 原样保留。

解码时按逆序执行：先还原两种 thinking 标签实体，最后将 `&amp;` 还原为 `&`。

规则 3 是可逆性的必要条件——否则输入里字面的 `&lt;thinking&gt;` 会与规则 1 的编码结果混淆。
但它被收窄到只针对这三种歧义前缀，因此 `a && b`、`?x=1&y=2`、`R&D` 这类普通内容不受影响，
对不含歧义序列的文本编码是幂等的（不会跨轮累积转义层）。

该编码无条件应用于所有 assistant 载荷，与消息里是否存在 thinking block 无关，
因此解码方无需先判断消息形状。编码后的载荷中出现的 `<thinking>` / `</thinking>`
只可能是 kiro.rs 添加的那一对真实边界。

### Tool Use

服务端会把 Anthropic tools 转成 Kiro 工具定义，并处理以下兼容逻辑：

- 默认 `toolCompatibilityMode=claude-code`：把 Claude Code 内置工具双向映射为 Kiro 原生工具，覆盖 `Read` / `Write` / `Edit` / `Bash` / `Glob` / `Grep` / `LS` / `WebSearch` 等常见工具。
- 工具入参会做字段转换，例如 Claude Code 的 `file_path` / `content` 会转换为 Kiro 侧的 `path` / `text`，响应返回客户端前再映射回 Anthropic / Claude Code 期望的形态。
- 流式响应里的 `tool_use.input` 会先累积，只有 JSON 完整、字段转换完成后才输出给客户端，避免半截参数触发 `Invalid tool parameters` 或提前执行。
- 会过滤 Kiro 工具 XML 泄漏和不完整的工具片段，减少模型把内部 `<invoke>` / 工具 schema 直接吐给客户端的情况。
- 长工具名会被缩短，并在响应流中恢复原始名称。
- 孤立的 `tool_use` / `tool_result` 会被过滤或修复，避免上游因消息配对错误返回不可恢复错误。
- tool_result 中的图片会提升到 Kiro 顶层图片字段，并走同一套图片缩放逻辑。

如果需要排查上游原始行为，可以把 `toolCompatibilityMode` 设为 `raw`，此时会保留旧的 schema 透传方式。

### WebSearch

支持 Anthropic web_search tool：

```json
{
  "model": "claude-sonnet-5",
  "max_tokens": 2048,
  "stream": true,
  "tools": [
    {
      "type": "web_search_20250305",
      "name": "web_search",
      "max_uses": 5
    }
  ],
  "messages": [{ "role": "user", "content": "搜索今天的相关信息" }]
}
```

纯 web_search 请求会直接走上游 MCP 搜索接口。混合工具场景下，如果上游返回只包含 `web_search` 的工具调用，`kiro-rs` 会内部调用同一套 MCP 搜索接口，把结果作为 tool_result 喂回上游，直到上游停止搜索或达到轮数限制；其它工具调用会原样返回给客户端。

<a id="images"></a>

## 图片处理

入站图片会在本地 CPU 上按需压缩，默认策略：

- 长边上限：`1568px`
- base64 字段大小上限：`400000`
- JPEG 质量：`85`
- PNG / JPEG / WebP 大图会重编码为 JPEG
- GIF 保留原格式，避免破坏动画
- 解码失败时保留原图并记录 warning，不会让整个请求失败

环境变量：

| 变量                          |   默认值 | 说明                             |
| ----------------------------- | -------: | -------------------------------- |
| `KIRO_RS_IMAGE_RESIZE`        |      `1` | `0`、`false`、`no`、`off` 可关闭 |
| `KIRO_RS_IMAGE_MAX_LONG_SIDE` |   `1568` | 长边像素上限                     |
| `KIRO_RS_IMAGE_MAX_BYTES`     | `400000` | base64 字段大小阈值              |
| `KIRO_RS_IMAGE_JPEG_QUALITY`  |     `85` | JPEG 输出质量                    |
| `KIRO_RS_IMAGE_CACHE_MAX_BYTES` | `67108864` | 缩放结果跨请求缓存的记账上限（字节，约 64MB），`0` 关闭缓存；进程启动后首次处理图片时读取 |

### 图片 URL

`/v1/messages` 与 `/cc/v1/messages` 的图片块支持 `{"type": "url", "url": "https://..."}`；OpenAI 兼容接口（`/v1/chat/completions` 的 `image_url`、`/v1/responses` 的 `input_image`）里的 http(s) 图片地址走同一套逻辑。Kiro 上游只接受图片字节，服务端会先把图片下载下来转成 base64，再走上面的压缩流程。

- 只允许 `http` / `https`；格式按文件头识别（PNG / JPEG / GIF / WebP），不依赖响应的 `Content-Type`
- 默认拒绝回环、内网、链路本地等非公网地址（含域名解析结果和重定向的每一跳），下载不走代理
- 本轮消息里的图片下载失败时返回 400 并说明原因；历史消息里的图片失效时替换成 `[image unavailable: <url>]` 占位文本
- 下载结果按 URL 在内存中缓存 1 小时（上限约 64MB），多轮对话不会重复下载
- 单次请求最多下载 20 个不同的 URL

| 变量                              |     默认值 | 说明                                                         |
| --------------------------------- | ---------: | ------------------------------------------------------------ |
| `KIRO_RS_IMAGE_URL_FETCH`         |        `1` | `0`、`false`、`no`、`off` 可关闭；关闭后本轮带 URL 图片的请求返回 400 |
| `KIRO_RS_IMAGE_URL_MAX_BYTES`     | `10485760` | 单张图片大小上限（字节）                                     |
| `KIRO_RS_IMAGE_URL_TIMEOUT_SECS`  |       `15` | 单张图片下载总超时（秒）                                     |
| `KIRO_RS_IMAGE_URL_ALLOW_PRIVATE` |        `0` | 设为 `1` 允许访问内网地址；仅在网关与图片源同处可信内网时开启 |

以上变量在进程启动后首次处理 URL 图片或文档时读取。

### PDF 文档

`/v1/messages` 与 `/cc/v1/messages` 支持 Anthropic 的文档块：

```json
{"type": "document", "source": {"type": "url", "url": "https://example.com/report.pdf"}}
```

`source` 支持三种形式：`url`（http / https 地址的 PDF）、`base64`（`media_type: application/pdf`）、`text`（`media_type: text/plain`）。

Kiro 上游没有文档输入通道，服务端按页处理 PDF 后再发给模型：有文字层的页提取文字，合并成一个文本块（带 `title`、`context` 和来源地址，多页时每页以 `[page N]` 开头）；没有文字层的页（扫描件）渲染成 JPEG 图片（长边 1568px），作为图片块跟在文本块后面，之后走上面的图片压缩流程；有文字层但带图片或图表的页，文字照常提取，另外再附一张整页图片。因此：

- 带图判定是按绘制指令估算的：页内图片合计占页面面积 3% 以上，或矢量路径不少于 30 条且其中至少 5 条宽高都超过 20pt。表格线、单个背景框不算；很小的图标、路径很少的简单示意图可能漏判，这类页只有文字能到达模型
- 版式：默认只有扫描页和带图表的页附图，普通文字页只有文字，排版（分栏、字号、位置）不保留。设置 `KIRO_RS_DOCUMENT_ALL_PAGE_IMAGES=1` 后，剩余额度按页码顺序分给普通文字页，模型能看到这些页的原貌，代价是请求体和图片 token 明显增加
- 一个 PDF 最多把 10 页转成图片，扫描页优先，剩余额度按页码顺序给带图表的文字页，超出的页在文本末尾注明；每页图片约 200–400KB（base64），页数多时请求体会明显变大
- 需要打开密码的 PDF 无法读取，本轮请求返回 400 并说明原因
- URL 文档沿用图片 URL 的下载规则：公网地址限制、失败处理、1 小时缓存、单次请求 20 个 URL 的上限（图片和文档合计）、`KIRO_RS_IMAGE_URL_FETCH` / `_ALLOW_PRIVATE`；下载超时单独配置
- `base64` 和 `text` 形式不需要下载，不受 `KIRO_RS_IMAGE_URL_FETCH` 影响

| 变量                                |     默认值 | 说明                                                     |
| ----------------------------------- | ---------: | -------------------------------------------------------- |
| `KIRO_RS_DOCUMENT_URL_MAX_BYTES`    | `33554432` | 单个 URL 文档大小上限（字节，约 32MB）                    |
| `KIRO_RS_DOCUMENT_URL_TIMEOUT_SECS` |       `30` | 单个 URL 文档下载总超时（秒）                             |
| `KIRO_RS_DOCUMENT_MAX_IMAGE_PAGES`  |       `10` | 一个 PDF 最多转成图片的页数（扫描页与带图表的文字页合计）；`0` 关闭页面转图片 |
| `KIRO_RS_DOCUMENT_ALL_PAGE_IMAGES` | `0` | 设为 `1` 时普通文字页也附整页图片（保留版式），仍受上面的页数上限约束 |

PDF 解析（文字提取加页面渲染）另有 30 秒的时间预算，用完后不再渲染剩余的页。

OpenAI 兼容接口的文件输入走同一套逻辑：

```json
{"type": "file", "file": {"file_url": "https://example.com/report.pdf", "filename": "report.pdf"}}
```

- `/v1/chat/completions` 用 `{"type": "file", "file": {...}}`，`/v1/responses` 用 `{"type": "input_file", ...}`（字段平铺）
- `file_url`：http / https 地址的 PDF。OpenAI 官方的 Chat Completions 没有这个字段，这里是扩展
- `file_data`：`data:application/pdf;base64,...`、不带前缀的 base64、`data:text/plain;base64,...`，或 http / https 地址
- `filename` 作为文档标题
- 只有 `file_id` 的请求返回 400：文件存放在 OpenAI 侧，网关取不到

<a id="usage-cache-logs"></a>

## 用量、缓存与日志

运行数据默认落在 `credentials.json` 所在目录。

```text
data/
├── config.json
├── credentials.json
├── client_api_keys.json
├── kiro_stats.json
├── kiro_balance_cache.json
├── proxy_pool.json
├── cache_metering.json
├── traces.db
└── usage_log.YYYY-MM-DD.jsonl
```

说明：

- `client_api_keys.json`：Admin 生成的 `csk_*` 客户端 Key，明文存储，用于鉴权。
- `kiro_stats.json`：凭据成功 / 失败 / 额度 / 冷却等统计。
- `kiro_balance_cache.json`：凭据订阅、额度、邮箱等缓存。
- `proxy_pool.json`：代理池与健康状态。
- `cache_metering.json`：prompt cache 计量缓存，定期落盘。
- `traces.db`：SQLite 请求链路追踪数据库，WAL 模式。
- `usage_log.*.jsonl`：按日滚动请求用量日志。

`CacheMeter` 会基于 `cache_control` 和会话信息模拟 Anthropic prompt cache 口径，输出互斥的：

- `input_tokens`
- `cache_creation_input_tokens`
- `cache_read_input_tokens`
- `output_tokens`

<a id="admin-ui"></a>

## 🖥️ Admin UI

启用 `adminApiKey` 后访问 `/admin`。当前页面：

- 概览：整体请求量、token、模型分布、凭据贡献。
- 凭据管理：添加、SSO 登录、重登、删除、禁用、优先级、余额、模型列表、超额开关、代理绑定、响应测试、隐私模式。
- 客户端 Key：创建、编辑、禁用、删除、重置统计。
- 分组：管理凭据分组，并按组隔离调度。
- 请求日志：查询 `traces.db`，查看失败原因、状态码、凭据尝试链路、端点切换和 token 用量。

Admin 还提供：

- Social、IdC / Enterprise、企业 SSO / external_idp 登录流程。
- 批量导入 / 导出，兼容 Account Manager、Kiro-Go、CLiProxyAPIPlus 等 JSON 格式。
- 全局代理设置、凭据级代理、代理池健康检查、自动停用和批量分配。
- 凭据负载均衡、代理负载均衡、普通 429 重试策略、账号级风控故障转移配置。
- trace / usage log 保留策略。
- 在线更新、自动更新和回退。

### 监控通知

设置菜单 →「监控通知」，通过企业微信、飞书、钉钉的群机器人发送告警，默认关闭。配置保存在 `config.json` 的 `monitor` 字段，修改后立即生效。

如需将用量（容量）告警单独发到另一个飞书群，在「通知渠道」中新增飞书机器人，填写新群的 webhook，只勾选「用量（容量）」。在原渠道取消勾选「用量（容量）」，开启「启用监控通知」和「启用用量告警」后保存。用量恢复通知也会发到新群。若新渠道停用或发送失败，系统不会转发到未勾选该类型的渠道。

| 字段 | 默认值 | 说明 |
| --- | --- | --- |
| `enabled` | `false` | 总开关 |
| `channels` | `[]` | 群机器人列表，`kind` 为 `wecom` / `feishu` / `dingtalk`；`secret` 是飞书「签名校验」或钉钉「加签」的密钥，可选 |
| `channels[].alertTypes` | `["usage", "noClaude", "idle"]` | 每个渠道接收的告警类型，至少选一种。依次为用量（含恢复）、无 Claude 模型（含可用账号为零）、无请求（含恢复）。旧配置默认接收全部 |
| `usageAlertEnabled` | `true` | 用量告警开关 |
| `usageThresholdsPercent` | `[80, 90, 100]` | 单个账号用量达到该百分比时通知，1 到 100 |
| `noClaudeAlertEnabled` | `true` | 无 Claude 模型告警开关 |
| `idleAlertEnabled` | `true` | 无请求告警开关 |
| `idleThresholdsMinutes` | `[10, 30]` | 多级阈值（分钟）。距最近一条成功请求日志的时长每跨过一档通知一次 |
| `quietPeriods` | `[]` | 免打扰时段，如 `[{"start": "23:00", "end": "08:00"}]`，按服务器本地时区判断，结束早于开始表示跨零点。默认为空，全天通知 |

- 无 Claude 模型告警、用量告警及用量恢复通知会列出每个账号的创建时间，取自管理后台的「加入时间」（`createdAt`），按北京时间显示到分钟。时间缺失或格式无效时显示「未知」。
- 用量告警：数据来自余额后台刷新（默认每 5 分钟一轮，`balanceRefreshIntervalSecs` 为 0 时没有数据来源）。支持 1 至 3 档，跨多档只通知最高档，回落到已告警档位以下时通知恢复。旧配置 usageThresholdPercent 为 90 时升级为默认三档，其他值保留为单档。已禁用的账号不检查。
- 无 Claude 模型告警：拉取或刷新模型列表时（后台每 `modelCacheTtlSecs / 2` 秒刷新一次，默认 30 分钟，也包括管理后台查询模型列表、新增凭据），发现账号没有 Claude 模型会自动移到 `no_claude` 分组。通知列出剩余可用账号数（排除禁用和 `no_claude` 分组）和每个移入账号的已用量、总额度及占比，如 `908.88 / 1000（90.9%）`。即使关闭用量告警，仍会读取余额缓存并按需补查。补查失败时可使用最近一小时的缓存，没有有效数据则显示「用量暂不可用」。
- 每 30 秒检查 Claude 可用账号数，降至零时告警一次。同一账号只通知一次，模型列表恢复 Claude 后再次消失会重新通知。同一轮刷新的多个账号合并成一条消息。没发出去的告警（免打扰、发送失败）在下一次刷新到该账号时补发。
- 无请求告警：每 30 秒检查一次。报错不重置计时，告警会提示期间有请求报错。成功请求恢复后发送一条恢复通知。服务重启后从启动时刻开始计时。
- 免打扰时段内不发送任何告警。用量告警和无 Claude 模型告警在时段结束后的下一轮刷新补发；无请求告警从时段结束时刻重新计时。
- 钉钉机器人的安全设置如果选「自定义关键词」，关键词填 `kiro.rs`，所有通知标题都包含它。
- webhook 地址必须是 `https://`。Admin API 返回的地址经过脱敏，密钥只返回是否已设置。

<a id="proxy-region"></a>

## 代理和 Region

### Region 优先级

Token 刷新：

```text
credential.authRegion -> credential.region -> config.authRegion -> config.region
```

API 请求：

```text
credential.apiRegion -> config.apiRegion -> resolved profileArn region -> config.region
```

部分 REST / 管理类上游接口只在 `us-east-1` 和 `eu-central-1` 提供服务，代码会按账号区域选择候选端点并在必要时回退。

### 代理优先级

```text
credential.proxyUrl -> config.proxyUrl -> direct
```

凭据级 `proxyUrl` 填 `direct` 表示即使配置了全局代理也直连。

全局代理和凭据级代理都可以配置多个候选，使用逗号、空白或换行分隔即可。代理池支持单个 / 批量添加、测活、自动停用和删除；请求时如果当前代理失败，会按候选顺序切换，候选里包含 `direct` 时可自动直连兜底。

`proxyBalancingMode` 支持：

- `sticky`：粘性会话。某个凭据通过某个代理请求成功后，后续优先复用该代理，直到该代理失败或被停用。
- `round_robin`：轮询。按进程内游标在可用代理之间分配。
- `least_load`：最小负载。优先选择当前 in-flight 最少的代理。

支持：

- `http://host:port`
- `https://host:port`
- `socks5://host:port`

如果 `rustls` 环境下代理或证书行为异常，可以在 `config.json` 中切到：

```json
{
  "tlsBackend": "native-tls"
}
```

<a id="load-balancing-failover"></a>

## 单凭据 TPM 和并发控制

在凭据管理中打开「编辑」，设置「模型请求预算」。也可以用 `PUT /api/admin/credentials/{id}` 局部更新，未传字段保持原值。默认关闭。以下配置只统计，不会因为 TPM 或并发超限而拒绝请求。

```json
{
  "tpmLimit": 50000,
  "tpmIncludeCache": false,
  "maxConcurrency": 2,
  "tpmMonitorOnly": true
}
```

- `tpmLimit` 和 `maxConcurrency` 各自为 0 时不限。将 `tpmMonitorOnly` 切换为 false 后才执行配置的上限。原 RPM、预热和上游限流规则始终有效。
- 计量范围为本进程内每个凭据的模型推理请求，包括流式、非流式以及联网搜索中的模型轮次。MCP 工具调用、管理接口和模型列表查询不占用该预算。进程重启后统计清空，多实例间不共享。
- 在发往上游前，按完整输入估算值加请求的 `max_tokens` 预留。预留时还不知道缓存命中情况，可能高于最终用量。若单次预估超过上限，即使空闲也可能返回 429，需要调整请求预算或上限。估算误差也可能使结算值超过上限，不会截断已发出的响应。
- 请求完成后按原计量数据释放预留并记入最近 60 秒的输入与输出量。`tpmIncludeCache` 决定是否加上缓存读写。未结算就取消或重试会释放预留。预算不会改写用量、积分或计费系数。
- 达到上限时跳过对应凭据。如果没有其他合格凭据，则返回本地 HTTP 429 和 `Retry-After`。本地拒绝仍会记为失败请求，不累计客户端 Token 和积分。
- `GET /api/admin/credentials` 返回 `tpmNonCache`、`tpmCacheRead`、`tpmCacheWrite`、`tpmReserved`、`budgetInFlight` 和 `budgetHits`。命中数按凭据的超限判定累计，包含仅统计模式下的判定，不能直接当作 HTTP 429 次数。

## Claude 会话统计与限制

在「凭据管理」查看每个凭据的 Claude 会话，展开「窗口与峰值」查看详情。添加或编辑凭据时可以设置「Claude 会话限制」。默认持续统计，所有上限均为 0，模式为 `off`。可通过 `PUT /api/admin/credentials/{id}` 局部更新 `sessionLimits`，未传字段保持原值。

```json
{
  "sessionLimits": {
    "mode": "off",
    "totalLimit": 0,
    "activeLimit": 0,
    "activeWindowSecs": 3600,
    "newLimit": 0,
    "newWindowSecs": 300,
    "concurrentLimit": 0,
    "queueTimeoutSecs": 30
  }
}
```

| 字段 | 行为 |
| --- | --- |
| `mode` | `off` 统计会话但不比较上限，`monitor` 额外统计超限并继续放行，`enforce` 执行上限 |
| `totalLimit` | 最近 24 小时内准入过的不同会话数，已存在的 ID 可继续使用 |
| `activeLimit` | 最近 `activeWindowSecs` 秒内的不同 ID 数，久未使用的会话再次活跃时需有空位 |
| `newLimit` | 最近 `newWindowSecs` 秒内首次准入的不同 ID 数。近 24 小时内见过的 ID 再次请求不增加计数 |
| `concurrentLimit` | 在途的不同会话数。同一会话同时发出多个请求只占一个会话槽，原有请求并发限制仍单独执行 |
| `queueTimeoutSecs` | 已在本凭据上的会话遇到并发满时的最长排队秒数，0 表示不排队 |

各上限范围为 0 至 65535，0 表示不限。两个窗口均为 1 至 86400 秒的整数，左端点到期即释放。排队超时为 0 至 600 秒。修改窗口或模式会沿用已有历史。模拟命中反映实际放行流量下的判断，后续请求仍能复用模拟超限的 ID。

上限只约束本凭据最近 24 小时没出现过的会话。已有会话不受总量、新增和活跃上限影响，不会因为这些上限被挤到其他凭据。并发会话满时，已有会话在本凭据排队，有会话结束就立即重试。超过 `queueTimeoutSecs` 仍没有空位时，才按新会话的方式改用其他凭据。

- 会话按转换后的 Claude 模型请求的 `conversationState.conversationId` 去重，独立于粘性开关。凭据准入时记录，包含后续上游失败的尝试。同凭据重试不会重复新增会话。流式和非流式请求在完成、出错或取消时释放在途计数。管理接口、MCP 工具请求和非 Claude 模型不占会话配额。
- 新会话在某个凭据超限时，与 TPM 预算一样跳过该凭据，改用本实例其他合格凭据。所有凭据都超限时才返回本地 HTTP 429 和 `Retry-After`，取各凭据中最短的等待时间。等待时间按当前窗口估算，并发超限提示 1 秒。拒绝和排队不增加会话、RPM、Token 预留或积分。配置独立于 `tpmMonitorOnly`。
- 本地 429 返回给上游网关后，是否改投其他渠道由网关的重试设置决定。改投后，该会话在新实例上按新会话计算。
- `GET /api/admin/credentials` 的 `sessionStats` 包含 `total24h`、`active15m`、`active60m`、`new5m`、`new15m`、配置窗口值 `active` 和 `newInWindow`、在途会话与请求及各自峰值。每条规则独立累计命中。一次准入判定即使命中多条规则也只累计一次 `wouldBlock` 或 `rejected`。`queued` 为排队过的请求数，`queueTimeouts` 为排队超时数（同时计入 `rejected`），`waiting` 为当前排队数。一个请求排队期间的多次重试只计一次。
- 配置沿用凭据文件的保存机制。会话统计仅在本实例内存中，重启后清空，各实例之间不共享。每个凭据保留最近 65536 个不同 ID 的摘要，超出时淘汰最久未使用的条目并累计 `evictions`。淘汰可能使会话数偏低或让旧会话被视作新增。
- 常规 Messages 请求日志在选号前保留会话 ID 和入口组 `requestGroup`，`sessionSource` 区分客户端提供的标识（`client`）和内容派生（`derived`）。本地限流记录为 `local_rate_limited`，在没有上游尝试时最终凭据为 0。旧记录无法补全缺失的字段。

## conversationId 观测与限制

按凭据统计每个 `conversationId` 的新增、活跃和在途情况，可选地限制每个凭据接受的新会话数。默认关闭，关闭时请求走原有路径，不改变会话 ID，也不保留任何状态。配置写在 `config.json` 的 `conversationControl`，值为默认时不写入文件；运行时通过 `GET` / `PUT /api/admin/config/conversation-control` 查看和局部更新（写回 `config.json`）。

```json
{
  "conversationControl": {
    "enabled": false,
    "mode": "observe",
    "scope": "credential",
    "limits": { "new10m": 0, "new30m": 0, "new1h": 0, "new6h": 0, "new24h": 0 }
  }
}
```

| 字段 | 行为 |
| --- | --- |
| `enabled` | 总开关，默认 `false`。关闭时每个挂点只读一次开关就返回；从开启切到关闭会清空统计 |
| `mode` | `observe`（默认）只统计，不改变任何请求的结果；`gate` 执行新增上限，并在 model_restricted 后停止换凭据 |
| `scope` | 只支持 `credential`：窗口、在途、RPM、并发和 model_restricted 熔断都按单个凭据维护 |
| `limits.new10m` … `limits.new24h` | 单个凭据在 10 分钟 / 30 分钟 / 1 小时 / 6 小时 / 24 小时内可接受的新 ID 数，0 表示不限，最大 65536（Admin API 拒绝更大的值，`config.json` 里更大的值按 65536 执行） |

- 已有 ID：本凭据最近 24 小时内出现过的 ID 一律放行，不受新增上限影响。新 ID 只有在已接受的新 ID 数达到某个窗口的上限时才被拒绝；第 N 新的已接受 ID 移出窗口后才有空位。被拒绝的请求不留下会话记录，不改写、不复用、不合并 conversationId。
- gate 拒绝时请求还没有发往上游：跳过该凭据改选其它合格凭据，所有凭据都超限才返回本地 HTTP 429（`rate_limit_error`，`Retry-After` 取各凭据中最短的等待时间，trace 记为 `local_rate_limited`，原因 `conversation_new_10m` 等）。准入之后、请求发往上游之前的任何失败都撤销这次准入，不占用新增名额：本凭据的 TPM、并发或 Claude 会话预算拒绝，token 刷新、profileArn 或端点解析失败，客户端在排队时断开。已经发往过上游的请求换号重试时（如账号级 429 后换号），在新凭据上不按新会话拦截，但计入新凭据的新增。所有凭据都不可用时，若其它凭据只是本地 RPM 打满或正在冷却、且比 conversationId 窗口更早恢复，`Retry-After` 取它们的等待时间。
- model_restricted（上游 200 但首帧「Your access to this model is restricted」）：关闭和 `observe` 时照旧换凭据重试；`gate` 时标记该 (凭据, 模型) 不可用后直接返回 403 `permission_error`，本请求不再换凭据、不重放。只熔断这个凭据的这个模型，之后的请求照常选其它凭据，渠道不受影响。
- 错误分类分开计数：`localRpm`（本地单账号 RPM）、`concurrency`（`maxConcurrency` 与 Claude 会话并发）、`localLimit`（TPM、Claude 会话上限、conversationId 新增上限）、`upstream429`、`modelRestricted`。按凭据统计每次尝试（`localRpm` 在本地 RPM 导致选号失败时，给每个 RPM 已满的候选凭据各记一次），`finalErrors` 统计最终返回给客户端的错误。返回给客户端的状态码不变。
- 共享凭据时所有客户端 Key 共同计入凭据的窗口；`users` 按客户端 Key 拆分最近 24 小时的新 ID，只用于诊断，不参与限制。`channel`（本实例）和 `groups`（按凭据分组）是各凭据之和，只做观测；一个会话经过多个凭据时每个凭据各计一次。
- 统计所有带 conversationId 的请求（不限 Claude 模型），与「Claude 会话统计与限制」互不影响。conversationId 的来源见会话粘性一节；`clientNew` / `derivedNew` 区分客户端提供和内容派生的 ID。没有客户端会话 ID 时，不同用户的 system 与第一条消息相同会派生出同一个 ID。
- 每个凭据的统计：各窗口的 `observedNew` / `acceptedNew` / `rejectedNew` / `wouldRejectNew` / `clientNew` / `derivedNew` / `active`，`known24h`，在途请求与在途会话（并发）及峰值，最近 60 秒准入的请求数 `rpm`，`gateReasons` 与 `lastGateReason`，`replaysIn`（已在其它凭据上游收到响应的请求改由本凭据重发并收到响应的次数；连接失败等没到上游的尝试不计），`modelRestrictedStops` / `modelRestrictedWouldStop`，`evictions`。`observe` 模式下超限的新 ID 计入 `wouldRejectNew` 并仍算作已接受。
- 状态只在本实例内存中，重启后清空，各实例之间不共享。每个凭据最多保留 65536 个 ID，超出时淘汰最久未使用的并累计 `evictions`。

## 负载均衡与故障转移

`loadBalancingMode` 支持：

- `priority`：优先使用 priority 数字最小的可用凭据。
- `balanced`：在可用凭据之间均衡分配。
- `least_conn`：优先使用当前 in-flight 最少的可用凭据，适合高并发账号池。

普通 429 与账号级风控 429 是两套策略：

- 普通 429 默认使用 `retryMode=failover`：先用同一凭据切换 `q` / `runtime` 独立限流端点，备用端点仍失败时再切换其它凭据；不对该凭据施加跨请求冷却，适合多账号池保持吞吐。
- `turbo` / `fast` / `balanced` / `steady` / `polite` 来自 Kiro-RS-Tool 的策略设计，分别对应从激进到保守的普通 429 冷却、重试次数、退避和是否尊重 `Retry-After`。
- `custom` 可手动设置普通 429 冷却、每凭据重试次数、退避范围、是否换凭据和是否尊重 `Retry-After`。
- 账号级 429 风控指上游返回 `USER_REQUEST_RATE_EXCEEDED`、`CREDIT_CONSUMPTION_RATE_EXCEEDED`、`SERVICE_REQUEST_RATE_EXCEEDED`，或 suspicious activity、5-minute credit limit 一类文案；开启 `accountThrottleFailover` 后会把当前凭据临时冷却并切换账号，冷却状态会在 Admin 凭据管理页展示。`accountThrottleMinHits` 大于 1 时，前几次命中只在原凭据上退避重试。
- 账号级 429 保护：以下开关默认全部关闭，关闭时行为与引入前一致，可逐项打开。ide / runtime / codewhisperer / amazonq 共享账号级限流，旧行为下同一账号的每个请求会先在 ide 吃 429 再沿链重发，备用端点偶尔成功会清掉该账号的限流状态并把会话绑回去。
  - `accountThrottleSkipEndpointFallback`：账号级 429 不走降级链，直接记命中、冷却、换号。普通 429 / 408 / 5xx / 容量类不受影响。
  - `accountThrottleKeepStateOnSuccess`：成功不清账号级限流状态。仍走降级链时，备用端点成功只累计成功次数，不清冷却、命中计数与失败计数，也不绑定会话；同账号并发在途的请求在 429 之后成功，不提前解除冷却；命中计数按 `accountThrottleHitWindowSecs` 自然过期，「429、成功」交替时也能累计到 `accountThrottleMinHits`。
  - `accountRateLimitEscalationEnabled`：上次速率冷却结束后 `accountRateLimitEscalationWindowSecs` 内再次进入速率冷却，第 n 次冷却 `accountRateLimitCooldownSecs × 2^(n-1)` 秒，上限 `accountRateLimitCooldownMaxSecs`；窗口内没有新的速率类 429 则回到第 1 级。冷却期间并发在途请求陆续返回的 429 不加级。
  - `accountRateLimitBreakerEnabled`：单凭据 10 分钟内速率类 429 达到 `accountRateLimitBreakerHits` 次时按 `accountThrottleCooldownSecs` 冷却，这一跳不再请求备用端点，trace 记为 `rate_limit_breaker`。
  - 逐级或熔断任一打开时，所有凭据都在冷却时返回的 `Retry-After` 取本凭据冷却时长与作用域内最早恢复时间中的较小者；两者都关时取本凭据冷却时长。
  - `credentialWarmupEnabled`：`createdAt` 不足 `credentialWarmupHours` 的凭据按 `min(rpmLimit, credentialWarmupRpm)` 限速（`rpmLimit=0` 时按预热 RPM），选号、会话粘性和本地 RPM 429 的 `Retry-After` 都按该值计算。缺少 `createdAt` 的旧凭据不受影响。
  - `rejectImageCountExceeded`：上游返回 `IMAGE_COUNT_EXCEEDED` 时直接返回 400 `invalid_request_error`，只请求一次上游。关闭时按普通 429 处理：同一凭据沿降级链重发后换号，最后返回 502。
  - 运行时通过 `GET/PUT /api/admin/config/account-throttle` 查看和部分更新，字段名：`skipEndpointFallback`、`keepThrottleStateOnSuccess`、`rateLimitEscalationEnabled`、`rateLimitEscalationWindowSecs`、`rateLimitCooldownMaxSecs`、`rateLimitBreakerEnabled`、`rateLimitBreakerHits`、`warmupEnabled`、`warmupHours`、`warmupRpm`、`rejectImageCountExceeded`。
- `GET /api/admin/credentials` 每个凭据返回 `rateLimit429Last10m`（最近 10 分钟速率类账号级 429 次数，始终统计）与 `rateLimitStrikes`（当前逐级次数，逐级关闭时为 0）。
- 容量类 429（`INSUFFICIENT_MODEL_CAPACITY`）换号无意义，网关在原凭据上退避重试。上游 5xx 且 reason 为 `MODEL_TEMPORARILY_UNAVAILABLE` 时直接返回 503 `overloaded_error`，附带 `Retry-After`（默认 5 秒）。
- 上游返回账号封禁时，凭据以 `Suspended` 原因禁用并写回凭据文件，不参与自愈，需要在 Admin 中人工启用。
- 自愈只恢复因连续失败禁用、且匹配当前模型和分组的凭据，受 `selfHealMinIntervalSecs` 和 `selfHealMaxConsecutiveRounds` 约束；凭据调用成功后连续轮数清零。

调度：

- 会话粘性：会话标识取自 Kiro 请求体的 `conversationState.conversationId`（Anthropic 请求由 `metadata.user_id` 中的 session UUID 生成）。绑定的凭据仍可用（未禁用、未冷却、RPM 未满、支持该模型、在分组内）时直接沿用，否则按负载均衡选号，并在上游成功后重新绑定。粘性命中不改变 priority 模式的当前凭据。绑定表在进程内存中，容量 8192 条。运行时可通过 `GET/PUT /api/admin/config/session-affinity` 查看命中统计、调整开关和 TTL。
- 模型感知路由：启动后后台为每个启用凭据拉取 `ListAvailableModels` 并按 `modelCacheTtlSecs` 周期刷新，新增凭据会立即预热。选号时凭据列表含请求模型则放行，不含（且其它凭据列表含有）则跳过；缓存缺失或模型未出现在任何列表中时，回退到按订阅名判断（含 FREE 的订阅不支持 Opus）。

故障处理：

- 单凭据连续 API 失败会增加失败计数，达到阈值后跳过。
- 402 / quota exhausted 会禁用该凭据并切换。
- 开启 `quotaResetRecoveryEnabled`（默认关闭，可在 Admin 设置菜单的「月度额度恢复」切换）后，后台在**北京时间每月 1 日 08:00** 开始逐个复查因额度用尽而禁用的凭据。只有订阅剩余额度大于 0 才会重新启用。手动禁用、Token 失效等其它原因禁用的凭据不受影响。
- 月度复查独立于普通余额刷新，即使 `balanceRefreshIntervalSecs` 为 0 也会按时执行。查询失败的账号每 5 分钟重试。服务重启时，如果账号最近的余额查询或调用记录仍停留在上个计费周期，后台会补查。
- 401 / 403 中识别到 bearer token 失效时，会对该凭据强制刷新一次 token 后重试。
- 普通 429 可按策略切换端点、切换凭据、短冷却或尊重 `Retry-After`。
- 429 + suspicious activity 可触发账号级冷却并切换凭据。
- 400 客户端请求错误不会切换凭据。
- 网关超时和部分不可恢复错误会快速失败，避免一次请求内无限放大重试。

<a id="updates-release"></a>

## 在线更新和发布

发布 tag `vX.Y.Z` 会触发 Release workflow：

- 校验 `Cargo.toml` 版本和 tag 一致。
- 构建 Admin UI。
- 构建多平台二进制。
- 构建并推送 Docker Hub 多架构镜像。
- 创建 GitHub Release。

Docker 镜像：

- `zyphrzero/kiro-rs:<version>`
- `zyphrzero/kiro-rs:latest`
- `zyphrzero/kiro-rs:beta`（master beta 构建）

容器内在线更新会下载对应平台二进制并替换当前可执行文件；替换后进程退出，由 Docker `restart: unless-stopped` 拉起新进程。回退依赖本地 `<exe>.backup`。

<a id="development"></a>

## 开发

常用命令：

```bash
# 后端测试
cargo test

# 前端构建
cd admin-ui && bun run build

# 后端 release 构建
cargo build --release

# 开启 debug 日志
RUST_LOG=debug ./target/release/kiro-rs
```

发布前建议：

```bash
cargo test
cd admin-ui && bun run build
git diff --check
```

<a id="project-structure"></a>

## 目录结构

```text
.
├── src/
│   ├── anthropic/      # Anthropic API 兼容层
│   ├── kiro/           # Kiro / Amazon Q 上游、token、endpoint、event-stream
│   ├── admin/          # Admin API、用量、trace、代理池、在线更新
│   ├── admin_ui/       # 嵌入式 Admin UI 静态资源路由
│   ├── model/          # CLI 参数和 config.json 模型
│   ├── common/         # 通用鉴权工具
│   ├── image_resize.rs # 图片缩放与 token 估算
│   ├── token.rs        # count_tokens 估算和远程 count_tokens 调用
│   └── main.rs         # 入口
├── admin-ui/           # React Admin UI
├── .github/workflows/  # build、docker、release workflows
├── docker-compose.yml
├── Cargo.toml
└── CHANGELOG.md
```

<a id="license"></a>

## License

见 [LICENSE](LICENSE)。

<a id="community"></a>

## 💬 社区支持

欢迎到 [linux.do](https://linux.do/) 交流、分享和反馈。

<a id="acknowledgements"></a>

## 🙏 致谢

本项目的实现离不开社区项目和反馈的帮助：

- [hank9999/kiro.rs](https://github.com/hank9999/kiro.rs)：原始 Rust 版 Kiro / Amazon Q 到 Anthropic Messages API 兼容代理基础。
- [ZyphrZero/kiro.rs](https://github.com/ZyphrZero/kiro.rs)：本仓库同步的二开上游，提供 `0.6.9` 系列核心源码、Kiro 协议适配和 Claude Code 兼容基础。
- [doitcan-oiu/kiro.rs-admin](https://github.com/doitcan-oiu/kiro.rs-admin)：参考并合并企业 SSO 无 `clientSecret` JSON 导入、`runtime` / `q` 双端点提高并发等改动思路。
- [GreyGunG/Kiro-RS-Tool](https://github.com/GreyGunG/Kiro-RS-Tool)：参考并合并 Claude Code 工具调用双向映射、流式半截 JSON 保护、Kiro 工具 XML 泄漏过滤、CCH / cache 计量修正、thinking 转换和可选 429 重试策略。
- [ngh1105/Kiro-Go](https://github.com/ngh1105/Kiro-Go)：参考 Kiro-Go 的登录、企业 SSO、模型兼容和多格式凭据导入思路。
- [Quorinex/Kiro-Go#131](https://github.com/Quorinex/Kiro-Go/pull/131)：参考 Azure AD / external_idp 凭据字段和刷新流程。
- [Kiro-account-manager](https://github.com/chaogei/Kiro-account-manager)：兼容其 `1.1.2` / `1.8.3` 账号导入导出格式，并支持 Account Manager 风格导出。
- CLiProxyAPIPlus / CLIProxyAPI 生态：兼容其扁平 JSON 凭据导出格式，包括 snake_case 字段、缺邮箱凭据、JWT scopes 推导等场景。
- [kiro2api](https://github.com/caidaoli/kiro2api)：API 兼容、路由和代理网关设计参考。
- [proxycast](https://github.com/aiclientproxy/proxycast)：代理池、管理面板和多账号代理调度设计参考。

感谢所有 issue、PR、测试和部署反馈的贡献者。
