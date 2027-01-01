//! 监控通知：群机器人发送 + 告警去重状态
//!
//! - 发送：企业微信 / 飞书 / 钉钉群机器人 webhook
//! - 用量告警：逐账号记录已通知的最高档，回落后通知恢复
//! - 无请求告警：多级阈值，每一档在一段空闲期内只通知一次，请求恢复后发恢复通知
//!
//! 这里只放与 HTTP / 状态机相关的逻辑，调度（何时检查）由 `AdminService` 负责。

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Duration;

use base64::Engine;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::kiro::token_manager::{ModelListEvent, NO_CLAUDE_GROUP};
use crate::model::monitor::{MonitorAlertType, MonitorConfig, NotifyChannel, NotifyChannelKind};

/// 单条消息里最多列出的账号数，避免超过机器人的消息长度上限
pub(super) const MAX_ACCOUNTS_PER_MESSAGE: usize = 20;
/// 单次 webhook 请求超时
pub const NOTIFY_TIMEOUT_SECS: u64 = 10;

/// 一条通知：标题 + 若干行正文，按渠道类型渲染成各自的消息格式
#[derive(Debug, Clone, PartialEq)]
pub struct Notification {
    pub title: String,
    pub lines: Vec<String>,
}

impl Notification {
    pub fn new(title: impl Into<String>, lines: Vec<String>) -> Self {
        Self {
            title: title.into(),
            lines,
        }
    }
}

/// 单个渠道的发送结果
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelSendResult {
    pub id: String,
    pub kind: NotifyChannelKind,
    pub name: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

// ============ 签名 ============

/// HMAC-SHA256（RFC 2104）。只在这里用到，直接基于 sha2 实现，不额外引入依赖。
fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut block = [0u8; BLOCK];
    if key.len() > BLOCK {
        block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    inner.update(block.map(|b| b ^ 0x36));
    inner.update(message);
    let mut outer = Sha256::new();
    outer.update(block.map(|b| b ^ 0x5c));
    outer.update(inner.finalize());
    outer.finalize().into()
}

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// 钉钉加签：key = secret，message = "{毫秒时间戳}\n{secret}"
fn dingtalk_sign(secret: &str, timestamp_ms: i64) -> String {
    let message = format!("{}\n{}", timestamp_ms, secret);
    b64(&hmac_sha256(secret.as_bytes(), message.as_bytes()))
}

/// 飞书签名校验：key = "{秒时间戳}\n{secret}"，message 为空
fn feishu_sign(secret: &str, timestamp_secs: i64) -> String {
    let key = format!("{}\n{}", timestamp_secs, secret);
    b64(&hmac_sha256(key.as_bytes(), b""))
}

// ============ 请求构造 ============

/// 按渠道类型构造 (最终请求 URL, JSON body)
fn build_request(
    channel: &NotifyChannel,
    n: &Notification,
    now_ms: i64,
) -> (String, serde_json::Value) {
    let secret = channel.secret.as_deref().filter(|s| !s.is_empty());
    let monitor_name = channel.name.trim();
    match channel.kind {
        NotifyChannelKind::Wecom => {
            let mut content = format!("**{}**", n.title);
            if !monitor_name.is_empty() {
                content.push_str("\n监控名称：");
                content.push_str(monitor_name);
            }
            for line in &n.lines {
                content.push('\n');
                content.push_str(line);
            }
            (
                channel.webhook_url.clone(),
                serde_json::json!({ "msgtype": "markdown", "markdown": { "content": content } }),
            )
        }
        NotifyChannelKind::Dingtalk => {
            // 钉钉 markdown 需要空行才会换行
            let mut text = format!("#### {}", n.title);
            if !monitor_name.is_empty() {
                text.push_str("\n\n监控名称：");
                text.push_str(monitor_name);
            }
            for line in &n.lines {
                text.push_str("\n\n");
                text.push_str(line);
            }
            let mut url = channel.webhook_url.clone();
            if let Some(secret) = secret {
                let sign = dingtalk_sign(secret, now_ms);
                url.push(if url.contains('?') { '&' } else { '?' });
                url.push_str(&format!(
                    "timestamp={}&sign={}",
                    now_ms,
                    urlencoding::encode(&sign)
                ));
            }
            (
                url,
                serde_json::json!({
                    "msgtype": "markdown",
                    "markdown": { "title": n.title, "text": text }
                }),
            )
        }
        NotifyChannelKind::Feishu => {
            let mut text = n.title.clone();
            if !monitor_name.is_empty() {
                text.push_str("\n监控名称：");
                text.push_str(monitor_name);
            }
            for line in &n.lines {
                text.push('\n');
                text.push_str(line);
            }
            let mut body = serde_json::json!({ "msg_type": "text", "content": { "text": text } });
            if let Some(secret) = secret {
                let ts = now_ms / 1000;
                body["timestamp"] = serde_json::Value::String(ts.to_string());
                body["sign"] = serde_json::Value::String(feishu_sign(secret, ts));
            }
            (channel.webhook_url.clone(), body)
        }
    }
}

/// 解析机器人接口的业务返回码。三家都是 HTTP 200 + body 里带错误码。
fn check_response_body(kind: NotifyChannelKind, body: &str) -> Result<(), String> {
    let value: serde_json::Value = serde_json::from_str(body)
        .map_err(|_| format!("响应不是 JSON: {}", truncate(body, 200)))?;
    let (code, msg) = match kind {
        NotifyChannelKind::Wecom | NotifyChannelKind::Dingtalk => (
            value.get("errcode").and_then(|v| v.as_i64()),
            value.get("errmsg").and_then(|v| v.as_str()),
        ),
        NotifyChannelKind::Feishu => (
            value
                .get("code")
                .or_else(|| value.get("StatusCode"))
                .and_then(|v| v.as_i64()),
            value
                .get("msg")
                .or_else(|| value.get("StatusMessage"))
                .and_then(|v| v.as_str()),
        ),
    };
    match code {
        Some(0) => Ok(()),
        Some(code) => Err(format!("错误码 {}: {}", code, msg.unwrap_or(""))),
        None => Err(format!("响应缺少错误码字段: {}", truncate(body, 200))),
    }
}

fn truncate(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}

/// webhook 地址脱敏：保留 scheme + host，其余只留末 4 位
pub fn mask_webhook_url(url: &str) -> String {
    let Some(rest) = url.strip_prefix("https://") else {
        return "****".to_string();
    };
    let host = rest.split(['/', '?']).next().unwrap_or("");
    let tail: String = {
        let chars: Vec<char> = url.chars().collect();
        chars[chars.len().saturating_sub(4)..].iter().collect()
    };
    format!("https://{}/****{}", host, tail)
}

// ============ 发送 ============

/// 向单个渠道发送，网络错误或 5xx 时重试一次。错误信息不包含 webhook 地址。
pub async fn send_to_channel(
    client: &reqwest::Client,
    channel: &NotifyChannel,
    n: &Notification,
) -> Result<(), String> {
    let mut last_err = String::new();
    for attempt in 0..2 {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        // 签名带时间戳，每次尝试都重新构造
        let (url, body) = build_request(channel, n, chrono::Utc::now().timestamp_millis());
        let resp = match client
            .post(&url)
            .timeout(Duration::from_secs(NOTIFY_TIMEOUT_SECS))
            .json(&body)
            .send()
            .await
        {
            Ok(resp) => resp,
            Err(e) => {
                last_err = format!("请求失败: {}", describe_reqwest_error(e));
                continue;
            }
        };
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if status.is_server_error() {
            last_err = format!("HTTP {}: {}", status.as_u16(), truncate(&text, 200));
            continue;
        }
        if !status.is_success() {
            return Err(format!("HTTP {}: {}", status.as_u16(), truncate(&text, 200)));
        }
        return check_response_body(channel.kind, &text);
    }
    Err(last_err)
}

/// 展开 reqwest 错误的 source 链（顶层信息通常只有 "error sending request"）。
/// 先去掉 URL，避免 webhook 地址里的 key 进入日志或响应。
fn describe_reqwest_error(e: reqwest::Error) -> String {
    let e = e.without_url();
    let mut out = e.to_string();
    let mut source = std::error::Error::source(&e);
    while let Some(s) = source {
        out.push_str(": ");
        out.push_str(&s.to_string());
        source = s.source();
    }
    out
}

/// 向一组渠道并发发送，返回每个渠道的结果
pub async fn send_to_channels(
    client: &reqwest::Client,
    channels: &[NotifyChannel],
    n: &Notification,
) -> Vec<ChannelSendResult> {
    let futures = channels.iter().map(|channel| async move {
        let result = send_to_channel(client, channel, n).await;
        if let Err(e) = &result {
            tracing::warn!(
                "监控通知发送失败（{} {}）: {}",
                channel.kind.label(),
                channel.name,
                e
            );
        }
        ChannelSendResult {
            id: channel.id.clone(),
            kind: channel.kind,
            name: channel.name.clone(),
            ok: result.is_ok(),
            error: result.err(),
        }
    });
    futures::future::join_all(futures).await
}

// ============ 用量告警 ============

/// 用量告警和无 Claude 模型告警共用同一份额度信息。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UsageSummary {
    pub used: f64,
    pub limit: f64,
    pub percentage: f64,
}

impl UsageSummary {
    fn formatted(self) -> String {
        format!(
            "{} / {}（{:.1}%）",
            fmt_number(self.used),
            fmt_number(self.limit),
            self.percentage
        )
    }
}

/// 一个账号当前的用量采样
#[derive(Debug, Clone, PartialEq)]
pub struct UsageSample {
    pub id: u64,
    pub email: Option<String>,
    pub created_at: Option<String>,
    pub usage: UsageSummary,
}

/// 已告警标记（持久化，重启后不重复通知）
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AlertMark {
    alerted_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    level: Option<f64>,
}

/// 持久化的告警标记，按告警类型分开
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AlertMarks {
    #[serde(default)]
    usage: HashMap<u64, AlertMark>,
    #[serde(default)]
    no_claude: HashMap<u64, AlertMark>,
    #[serde(default)]
    zero_available: bool,
}

impl AlertMarks {
    /// 解析状态文件。兼容早期只有用量标记的格式（顶层直接是 `{凭据ID: 标记}`）。
    fn parse(content: &str) -> Self {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(content) else {
            return Self::default();
        };
        let is_current = value
            .as_object()
            .is_some_and(|o| o.contains_key("usage") || o.contains_key("noClaude"));
        if is_current {
            serde_json::from_value(value).unwrap_or_default()
        } else {
            Self {
                usage: serde_json::from_value(value).unwrap_or_default(),
                ..Default::default()
            }
        }
    }
}

pub struct UsageBatch {
    pub samples: Vec<UsageSample>,
    pub threshold: f64,
    pub recovered: bool,
    next_level: Option<f64>,
}

pub fn usage_notification(
    samples: &[UsageSample],
    threshold: f64,
    recovered: bool,
) -> Notification {
    let action = if recovered {
        "已回落至"
    } else {
        "已达到"
    };
    let suffix = if recovered { "以下" } else { "" };
    let mut lines = vec![format!(
        "以下 {} 个账号用量{action} {}%{suffix}：",
        samples.len(),
        fmt_number(threshold)
    )];
    for s in samples.iter().take(MAX_ACCOUNTS_PER_MESSAGE) {
        let usage = if recovered {
            let used = fmt_number(s.usage.used);
            let limit = fmt_number(s.usage.limit);
            format!(
                "总额度 {limit}，已用 {used}（{:.1}%），剩余可用 {}",
                s.usage.percentage,
                fmt_number(s.usage.limit - s.usage.used)
            )
        } else {
            s.usage.formatted()
        };
        lines.push(account_line(
            s.id,
            s.email.as_deref(),
            &usage,
            s.created_at.as_deref(),
        ));
    }
    if samples.len() > MAX_ACCOUNTS_PER_MESSAGE {
        lines.push(format!(
            "……其余 {} 个账号请到管理后台查看",
            samples.len() - MAX_ACCOUNTS_PER_MESSAGE
        ));
    }
    Notification::new(
        if recovered {
            "kiro.rs 账号用量告警恢复"
        } else {
            "kiro.rs 账号用量告警"
        },
        lines,
    )
}

fn account_line(id: u64, email: Option<&str>, usage: &str, created_at: Option<&str>) -> String {
    let email = email.unwrap_or("未知邮箱");
    let beijing = chrono::FixedOffset::east_opt(8 * 3600).unwrap();
    let created_at = created_at
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| {
            dt.with_timezone(&beijing)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|| "未知".into());
    format!("#{id} {email}：{usage}，创建时间：{created_at}")
}

/// 去掉多余小数：90.0 → "90"，12.5 → "12.5"
fn fmt_number(v: f64) -> String {
    let rounded = (v * 100.0).round() / 100.0;
    if rounded.fract() == 0.0 {
        format!("{:.0}", rounded)
    } else {
        format!("{}", rounded)
    }
}

// ============ 无 Claude 模型告警 ============

/// 通知里展示的一个「无 Claude 模型」账号
#[derive(Debug, Clone, PartialEq)]
pub struct NoClaudeSample {
    pub id: u64,
    pub email: Option<String>,
    pub created_at: Option<String>,
    pub usage: Option<UsageSummary>,
}

pub fn no_claude_notification(samples: &[NoClaudeSample], available: usize) -> Notification {
    let count = format!("当前 Claude 可用账号：{available} 个。");
    if samples.is_empty() {
        return Notification::new("kiro.rs Claude 可用账号为 0", vec![count]);
    }
    let mut lines = vec![
        count,
        format!(
            "以下 {} 个账号已自动移到 {NO_CLAUDE_GROUP} 分组：",
            samples.len()
        ),
    ];
    for s in samples.iter().take(MAX_ACCOUNTS_PER_MESSAGE) {
        let usage = s
            .usage
            .filter(|u| u.limit > 0.0)
            .map(UsageSummary::formatted)
            .unwrap_or_else(|| "用量暂不可用".into());
        let mut line = account_line(s.id, s.email.as_deref(), &usage, s.created_at.as_deref());
        line.push('。');
        lines.push(line);
    }
    if samples.len() > MAX_ACCOUNTS_PER_MESSAGE {
        lines.push(format!(
            "……其余 {} 个账号请到管理后台查看",
            samples.len() - MAX_ACCOUNTS_PER_MESSAGE
        ));
    }
    Notification::new("kiro.rs 账号无 Claude 模型", lines)
}

// ============ 无请求告警 ============

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdleEvent {
    /// 空闲时长跨过了某一档阈值
    Alert { level_minutes: u64, idle_secs: i64 },
    /// 告警过的空闲期结束，请求恢复
    Recovered { idle_secs: i64 },
}

#[derive(Debug)]
struct IdleState {
    /// 当前空闲期的起点（Unix 秒）：最近一次请求、或监控最近一次处于停用/免打扰的时刻
    base: i64,
    /// 当前空闲期内已通知过的最高档位（分钟），0 表示尚未通知
    fired: u64,
}

pub fn idle_notification(event: IdleEvent, has_errors: bool) -> Notification {
    match event {
        IdleEvent::Alert {
            level_minutes,
            idle_secs,
        } => Notification::new(
            "kiro.rs 无请求告警",
            vec![
                if has_errors {
                    format!(
                        "已连续 {} 分钟没有成功请求日志，期间有请求报错",
                        idle_secs / 60
                    )
                } else {
                    format!("已连续 {} 分钟没有请求日志", idle_secs / 60)
                },
                format!("触发阈值：{} 分钟", level_minutes),
            ],
        ),
        IdleEvent::Recovered { idle_secs } => Notification::new(
            "kiro.rs 请求已恢复",
            vec![format!("本次无请求持续约 {} 分钟", idle_secs / 60)],
        ),
    }
}

// ============ 运行时状态 ============

/// 监控通知的运行时状态：当前配置 + 用量告警标记 + 空闲状态机
pub struct Monitor {
    config: Mutex<MonitorConfig>,
    marks: Mutex<AlertMarks>,
    /// 告警标记的持久化路径
    state_path: Option<PathBuf>,
    idle: Mutex<IdleState>,
}

impl Monitor {
    pub fn new(config: MonitorConfig, state_path: Option<PathBuf>, now_ts: i64) -> Self {
        let marks = state_path
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|s| AlertMarks::parse(&s))
            .unwrap_or_default();
        Self {
            config: Mutex::new(config),
            marks: Mutex::new(marks),
            state_path,
            idle: Mutex::new(IdleState {
                base: now_ts,
                fired: 0,
            }),
        }
    }

    pub fn config(&self) -> MonitorConfig {
        self.config.lock().clone()
    }

    pub fn set_config(&self, config: MonitorConfig) {
        *self.config.lock() = config;
    }

    pub fn channels_for(&self, alert_type: MonitorAlertType) -> Vec<NotifyChannel> {
        self.config
            .lock()
            .channels_for(alert_type, chrono::Local::now().time())
    }

    /// 只清理已删除的账号。缺失采样和发送失败均保留原来的告警档位。
    pub fn usage_alerts_due(
        &self,
        samples: &[UsageSample],
        existing_ids: &HashSet<u64>,
        thresholds: &[f64],
    ) -> Vec<UsageBatch> {
        let mut marks = self.marks.lock();
        let before = marks.usage.len();
        // 删除档位不代表账号用量回落，避免修改配置后误报恢复。
        marks.usage.retain(|id, mark| {
            existing_ids.contains(id) && mark.level.is_none_or(|v| thresholds.contains(&v))
        });
        if marks.usage.len() != before {
            self.save_marks(&marks);
        }
        let mut batches: Vec<UsageBatch> = Vec::new();
        for sample in samples {
            let previous = marks.usage.get(&sample.id).map(|m| {
                m.level.unwrap_or_else(|| match thresholds {
                    [single] => *single,
                    _ => 90.0,
                })
            });
            let next_level = thresholds
                .iter()
                .copied()
                .filter(|t| *t <= sample.usage.percentage)
                .max_by(f64::total_cmp);
            if previous == next_level {
                continue;
            }
            let recovered = previous > next_level;
            let threshold = if recovered { previous } else { next_level }.unwrap();
            if let Some(batch) = batches.iter_mut().find(|b| {
                b.threshold == threshold && b.next_level == next_level && b.recovered == recovered
            }) {
                batch.samples.push(sample.clone());
            } else {
                batches.push(UsageBatch {
                    samples: vec![sample.clone()],
                    threshold,
                    recovered,
                    next_level,
                });
            }
        }
        batches
    }

    pub fn mark_usage_sent(&self, batch: &UsageBatch, now_ts: i64) {
        let mut marks = self.marks.lock();
        for sample in &batch.samples {
            if let Some(level) = batch.next_level {
                marks.usage.insert(
                    sample.id,
                    AlertMark {
                        alerted_at: now_ts,
                        level: Some(level),
                    },
                );
            } else {
                marks.usage.remove(&sample.id);
            }
        }
        self.save_marks(&marks);
    }

    pub fn zero_available_due(&self, available: usize) -> bool {
        let mut marks = self.marks.lock();
        if available > 0 && marks.zero_available {
            marks.zero_available = false;
            self.save_marks(&marks);
        }
        available == 0 && !marks.zero_available
    }

    /// 根据一批模型列表事件找出需要通知的「无 Claude 模型」账号，同时清理失效标记：
    /// 模型列表里重新出现 Claude 的账号重新武装，已删除的账号丢弃标记。
    ///
    /// 同一账号在一批事件里出现多次时以最后一次为准。
    pub fn no_claude_alerts_due(
        &self,
        events: &[ModelListEvent],
        existing_ids: &HashSet<u64>,
    ) -> Vec<u64> {
        let mut latest: HashMap<u64, &ModelListEvent> = HashMap::new();
        for e in events {
            latest.insert(e.credential_id, e);
        }
        let mut marks = self.marks.lock();
        let before = marks.no_claude.len();
        marks.no_claude.retain(|id, _| {
            existing_ids.contains(id) && !latest.get(id).is_some_and(|e| e.has_claude)
        });
        let changed = marks.no_claude.len() != before;
        let mut due: Vec<u64> = latest
            .into_values()
            .filter(|e| {
                !e.has_claude
                    && existing_ids.contains(&e.credential_id)
                    && !marks.no_claude.contains_key(&e.credential_id)
            })
            .map(|e| e.credential_id)
            .collect();
        due.sort_unstable();
        if changed {
            self.save_marks(&marks);
        }
        due
    }

    /// 无 Claude 模型告警发送成功后记录标记
    pub fn mark_no_claude_alerted(
        &self,
        ids: impl IntoIterator<Item = u64>,
        now_ts: i64,
        available: usize,
    ) {
        let mut marks = self.marks.lock();
        marks.zero_available = available == 0;
        for id in ids {
            marks.no_claude.insert(
                id,
                AlertMark {
                    alerted_at: now_ts,
                    level: None,
                },
            );
        }
        self.save_marks(&marks);
    }

    fn save_marks(&self, marks: &AlertMarks) {
        let Some(path) = &self.state_path else {
            return;
        };
        match serde_json::to_string_pretty(marks) {
            Ok(json) => {
                if let Err(e) = std::fs::write(path, json) {
                    tracing::warn!("保存监控告警状态失败: {}", e);
                }
            }
            Err(e) => tracing::warn!("序列化监控告警状态失败: {}", e),
        }
    }

    /// 推进空闲状态机，返回本次需要发送的事件。
    ///
    /// - `active = false`（监控关闭 / 无请求告警关闭 / 免打扰时段）时把空闲起点推到现在，
    ///   这段时间不计入空闲时长。
    /// - `Alert` 不会在这里记为已通知，发送成功后调用 [`Monitor::idle_mark_fired`]，
    ///   发送失败则下一轮重试。
    pub fn idle_tick(
        &self,
        now_ts: i64,
        last_request_ts: i64,
        active: bool,
        thresholds_minutes: &[u64],
    ) -> Option<IdleEvent> {
        let mut state = self.idle.lock();
        if !active {
            state.base = now_ts;
            state.fired = 0;
            return None;
        }
        if last_request_ts > state.base {
            let recovered = (state.fired > 0).then_some(IdleEvent::Recovered {
                idle_secs: last_request_ts - state.base,
            });
            state.base = last_request_ts;
            state.fired = 0;
            if recovered.is_some() {
                return recovered;
            }
        }
        let idle_secs = now_ts - state.base;
        thresholds_minutes
            .iter()
            .copied()
            .filter(|m| *m > state.fired && (*m as i64) * 60 <= idle_secs)
            .max()
            .map(|level_minutes| IdleEvent::Alert {
                level_minutes,
                idle_secs,
            })
    }

    pub fn idle_mark_fired(&self, level_minutes: u64) {
        let mut state = self.idle.lock();
        state.fired = state.fired.max(level_minutes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn channel(kind: NotifyChannelKind, url: &str, secret: Option<&str>) -> NotifyChannel {
        NotifyChannel {
            id: "c1".into(),
            kind,
            name: "值班群".into(),
            webhook_url: url.into(),
            secret: secret.map(str::to_string),
            enabled: true,
            alert_types: MonitorAlertType::all(),
        }
    }

    fn note() -> Notification {
        Notification::new("标题", vec!["第一行".into(), "第二行".into()])
    }

    fn sample(id: u64, pct: f64) -> UsageSample {
        UsageSample {
            id,
            email: Some(format!("u{}@example.com", id)),
            created_at: None,
            usage: UsageSummary {
                used: pct,
                limit: 100.0,
                percentage: pct,
            },
        }
    }

    fn monitor() -> Monitor {
        Monitor::new(MonitorConfig::default(), None, 1_000)
    }

    #[test]
    fn hmac_sha256_matches_rfc4231_vectors() {
        // RFC 4231 Test Case 2
        assert_eq!(
            hex::encode(hmac_sha256(b"Jefe", b"what do ya want for nothing?")),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        // RFC 4231 Test Case 6：key 长于 block，需要先哈希
        assert_eq!(
            hex::encode(hmac_sha256(
                &[0xaa; 131],
                b"Test Using Larger Than Block-Size Key - Hash Key First"
            )),
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
    }

    #[test]
    fn wecom_request_is_markdown_without_signature() {
        let c = channel(NotifyChannelKind::Wecom, "https://qyapi.weixin.qq.com/x?key=k", None);
        let (url, body) = build_request(&c, &note(), 1_700_000_000_000);
        assert_eq!(url, "https://qyapi.weixin.qq.com/x?key=k");
        assert_eq!(body["msgtype"], "markdown");
        assert_eq!(
            body["markdown"]["content"],
            "**标题**\n监控名称：值班群\n第一行\n第二行"
        );
    }

    #[test]
    fn dingtalk_request_appends_timestamp_and_sign() {
        let c = channel(
            NotifyChannelKind::Dingtalk,
            "https://oapi.dingtalk.com/robot/send?access_token=t",
            Some("SECabc"),
        );
        let (url, body) = build_request(&c, &note(), 1_700_000_000_000);
        let sign = dingtalk_sign("SECabc", 1_700_000_000_000);
        assert_eq!(
            url,
            format!(
                "https://oapi.dingtalk.com/robot/send?access_token=t&timestamp=1700000000000&sign={}",
                urlencoding::encode(&sign)
            )
        );
        assert_eq!(body["markdown"]["title"], "标题");
        assert_eq!(
            body["markdown"]["text"],
            "#### 标题\n\n监控名称：值班群\n\n第一行\n\n第二行"
        );

        let unsigned = channel(NotifyChannelKind::Dingtalk, "https://d.example/send?access_token=t", None);
        let (url, _) = build_request(&unsigned, &note(), 1);
        assert_eq!(url, "https://d.example/send?access_token=t");
    }

    #[test]
    fn feishu_request_puts_sign_in_body() {
        let c = channel(NotifyChannelKind::Feishu, "https://open.feishu.cn/hook/x", Some("s3"));
        let (url, body) = build_request(&c, &note(), 1_700_000_000_999);
        assert_eq!(url, "https://open.feishu.cn/hook/x");
        assert_eq!(body["msg_type"], "text");
        assert_eq!(
            body["content"]["text"],
            "标题\n监控名称：值班群\n第一行\n第二行"
        );
        assert_eq!(body["timestamp"], "1700000000");
        assert_eq!(body["sign"], feishu_sign("s3", 1_700_000_000));

        let unsigned = channel(NotifyChannelKind::Feishu, "https://open.feishu.cn/hook/x", None);
        let (_, body) = build_request(&unsigned, &note(), 1);
        assert!(body.get("sign").is_none());
    }

    #[test]
    fn request_omits_monitor_name_when_channel_name_is_blank() {
        let mut c = channel(
            NotifyChannelKind::Feishu,
            "https://open.feishu.cn/hook/x",
            None,
        );
        c.name = "   ".into();
        let (_, body) = build_request(&c, &note(), 1);
        assert_eq!(body["content"]["text"], "标题\n第一行\n第二行");
    }

    #[test]
    fn all_monitor_alert_requests_include_monitor_name() {
        let c = channel(
            NotifyChannelKind::Feishu,
            "https://open.feishu.cn/hook/x",
            None,
        );

        let mut account = sample(1, 95.0);
        account.created_at = Some("2026-12-23T06:35:42Z".into());
        let usage = usage_notification(&[account], 90.0, false);
        let (_, usage_body) = build_request(&c, &usage, 1);
        assert_eq!(
            usage_body["content"]["text"],
            "kiro.rs 账号用量告警\n监控名称：值班群\n以下 1 个账号用量已达到 90%：\n#1 u1@example.com：95 / 100（95.0%），创建时间：2026-12-23 14:35"
        );

        let no_claude = no_claude_notification(
            &[NoClaudeSample {
                id: 35,
                email: Some("u35@example.com".into()),
                created_at: Some("2026-12-23T14:35:42+08:00".into()),
                usage: Some(UsageSummary {
                    used: 908.88,
                    limit: 1000.0,
                    percentage: 90.888,
                }),
            }],
            2,
        );
        let (_, no_claude_body) = build_request(&c, &no_claude, 1);
        assert_eq!(
            no_claude_body["content"]["text"],
            "kiro.rs 账号无 Claude 模型\n监控名称：值班群\n当前 Claude 可用账号：2 个。\n以下 1 个账号已自动移到 no_claude 分组：\n#35 u35@example.com：908.88 / 1000（90.9%），创建时间：2026-12-23 14:35。"
        );

        let alert = idle_notification(
            IdleEvent::Alert {
                level_minutes: 5,
                idle_secs: 300,
            },
            false,
        );
        let (_, alert_body) = build_request(&c, &alert, 1);
        assert_eq!(
            alert_body["content"]["text"],
            "kiro.rs 无请求告警\n监控名称：值班群\n已连续 5 分钟没有请求日志\n触发阈值：5 分钟"
        );

        let recovery = idle_notification(IdleEvent::Recovered { idle_secs: 300 }, false);
        let (_, recovery_body) = build_request(&c, &recovery, 1);
        assert_eq!(
            recovery_body["content"]["text"],
            "kiro.rs 请求已恢复\n监控名称：值班群\n本次无请求持续约 5 分钟"
        );
    }

    #[test]
    fn response_body_error_codes() {
        use NotifyChannelKind::*;
        assert!(check_response_body(Wecom, r#"{"errcode":0,"errmsg":"ok"}"#).is_ok());
        assert!(check_response_body(Dingtalk, r#"{"errcode":310000,"errmsg":"sign not match"}"#)
            .unwrap_err()
            .contains("310000"));
        assert!(check_response_body(Feishu, r#"{"code":0,"msg":"success"}"#).is_ok());
        assert!(check_response_body(Feishu, r#"{"StatusCode":0,"StatusMessage":"success"}"#).is_ok());
        assert!(check_response_body(Feishu, r#"{"code":19021,"msg":"sign match fail"}"#).is_err());
        assert!(check_response_body(Wecom, "<html>").is_err());
        assert!(check_response_body(Wecom, "{}").is_err());
    }

    #[test]
    fn mask_hides_key_but_keeps_host() {
        let masked = mask_webhook_url("https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=abcdef123456");
        assert_eq!(masked, "https://qyapi.weixin.qq.com/****3456");
        assert!(!masked.contains("abcdef"));
    }

    #[test]
    fn usage_recovery_shows_current_balance_per_account() {
        let mut partial = sample(1, 12.5);
        partial.created_at = Some("2026-12-23T06:35:42Z".into());
        partial.usage.limit = 250.0;
        partial.usage.used = 31.25;
        let note = usage_notification(&[partial, sample(2, 0.0)], 80.0, true);
        assert_eq!(
            note.lines[1],
            "#1 u1@example.com：总额度 250，已用 31.25（12.5%），剩余可用 218.75，创建时间：2026-12-23 14:35"
        );
        assert_eq!(
            note.lines[2],
            "#2 u2@example.com：总额度 100，已用 0（0.0%），剩余可用 100，创建时间：未知"
        );
    }

    #[test]
    fn usage_levels_retry_recover_and_rearm() {
        let m = monitor();
        let ids = [1].into();
        let due = |pct| m.usage_alerts_due(&[sample(1, pct)], &ids, &[80., 90., 100.]);
        assert!(due(79.).is_empty());
        for (pct, threshold, recovered) in [
            (80., 80., false),
            (90., 90., false),
            (100., 100., false),
            (85., 100., true),
            (0., 80., true),
            (99., 90., false),
        ] {
            assert_eq!(due(pct).len(), 1);
            let batch = due(pct).pop().unwrap();
            assert_eq!((batch.threshold, batch.recovered), (threshold, recovered));
            let note = usage_notification(&batch.samples, batch.threshold, batch.recovered);
            assert_eq!(note.title.contains("恢复"), recovered);
            m.mark_usage_sent(&batch, 1000);
            assert!(due(pct).is_empty());
        }
        m.usage_alerts_due(&[], &ids, &[90.]);
        assert!(due(99.).is_empty());
        m.usage_alerts_due(&[], &HashSet::new(), &[90.]);
        assert_eq!(due(99.).len(), 1);
    }

    #[test]
    fn usage_and_zero_marks_persist_across_restart() {
        let path = std::env::temp_dir().join(format!("kiro-monitor-{}.json", uuid::Uuid::new_v4()));
        let new = || Monitor::new(MonitorConfig::default(), Some(path.clone()), 0);
        let m = new();
        let ids = [7].into();
        let due = m.usage_alerts_due(&[sample(7, 85.)], &ids, &[80., 90.]);
        m.mark_usage_sent(&due[0], 123);
        assert!(m.zero_available_due(0));
        assert!(no_claude_notification(&[], 0).title.contains("可用账号为 0"));
        m.mark_no_claude_alerted([], 123, 0);
        let m = new();
        assert!(!m.zero_available_due(0));
        assert!(!m.zero_available_due(1));
        assert!(m.zero_available_due(0));
        assert!(
            m.usage_alerts_due(&[sample(7, 85.)], &ids, &[80., 90.])
                .is_empty()
        );
        assert_eq!(
            m.usage_alerts_due(&[sample(7, 95.)], &ids, &[80., 90.])
                .len(),
            1
        );
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn errors_do_not_recover_idle_alert() {
        let m = monitor();
        let event = m.idle_tick(1300, 0, true, &[5]).unwrap();
        assert!(idle_notification(event, true).lines[0].contains("期间有请求报错"));
        m.idle_mark_fired(5);
        assert!(m.idle_tick(1330, 0, true, &[5]).is_none());
        assert!(matches!(
            m.idle_tick(1360, 1350, true, &[5]),
            Some(IdleEvent::Recovered { .. })
        ));
    }

    #[test]
    fn idle_fires_each_level_once_then_recovers() {
        let m = monitor(); // base = 1000
        let levels = [10, 30];
        let at = |min: i64| 1_000 + min * 60;

        assert_eq!(m.idle_tick(at(9), 0, true, &levels), None);

        let alert10 = IdleEvent::Alert { level_minutes: 10, idle_secs: 600 };
        assert_eq!(m.idle_tick(at(10), 0, true, &levels), Some(alert10));
        // 发送失败（未标记）时下一轮重试
        assert!(matches!(
            m.idle_tick(at(11), 0, true, &levels),
            Some(IdleEvent::Alert { level_minutes: 10, .. })
        ));
        m.idle_mark_fired(10);
        assert_eq!(m.idle_tick(at(12), 0, true, &levels), None);

        assert!(matches!(
            m.idle_tick(at(30), 0, true, &levels),
            Some(IdleEvent::Alert { level_minutes: 30, .. })
        ));
        m.idle_mark_fired(30);
        assert_eq!(m.idle_tick(at(500), 0, true, &levels), None);

        // 第 40 分钟来了请求
        assert_eq!(
            m.idle_tick(at(41), at(40), true, &levels),
            Some(IdleEvent::Recovered { idle_secs: 40 * 60 })
        );
        // 恢复后重新计时
        assert_eq!(m.idle_tick(at(49), at(40), true, &levels), None);
        assert!(matches!(
            m.idle_tick(at(50), at(40), true, &levels),
            Some(IdleEvent::Alert { level_minutes: 10, .. })
        ));
    }

    #[test]
    fn idle_skips_to_highest_crossed_level() {
        let m = monitor();
        assert!(matches!(
            m.idle_tick(1_000 + 45 * 60, 0, true, &[10, 30, 60]),
            Some(IdleEvent::Alert { level_minutes: 30, .. })
        ));
    }

    #[test]
    fn idle_requests_without_prior_alert_do_not_notify_recovery() {
        let m = monitor();
        assert_eq!(m.idle_tick(1_300, 1_200, true, &[10]), None);
    }

    #[test]
    fn idle_time_inside_quiet_period_is_not_counted() {
        let m = monitor();
        let levels = [10];
        // 免打扰期间空闲了 8 小时
        assert_eq!(m.idle_tick(1_000 + 8 * 3600, 0, false, &levels), None);
        let quiet_end = 1_000 + 8 * 3600;
        // 免打扰结束后从头计时
        assert_eq!(m.idle_tick(quiet_end + 9 * 60, 0, true, &levels), None);
        assert!(matches!(
            m.idle_tick(quiet_end + 10 * 60, 0, true, &levels),
            Some(IdleEvent::Alert { level_minutes: 10, idle_secs: 600 })
        ));
    }

    fn model_event(id: u64, has_claude: bool) -> ModelListEvent {
        ModelListEvent {
            credential_id: id,
            has_claude,
        }
    }

    #[test]
    fn no_claude_alert_fires_once_and_rearms_when_claude_returns() {
        let m = monitor();
        let ids: HashSet<u64> = [1, 2].into();

        let due = m.no_claude_alerts_due(&[model_event(1, false), model_event(2, true)], &ids);
        assert_eq!(due, vec![1]);

        // 未标记（发送失败 / 免打扰）时下一次刷新仍然到期
        assert_eq!(
            m.no_claude_alerts_due(&[model_event(1, false)], &ids).len(),
            1
        );

        m.mark_no_claude_alerted([1], 1_000, 1);
        assert!(
            m.no_claude_alerts_due(&[model_event(1, false)], &ids)
                .is_empty()
        );

        // 模型列表重新出现 Claude 后，再次消失会重新通知
        assert!(
            m.no_claude_alerts_due(&[model_event(1, true)], &ids)
                .is_empty()
        );
        assert_eq!(
            m.no_claude_alerts_due(&[model_event(1, false)], &ids).len(),
            1
        );
    }

    #[test]
    fn no_claude_batch_uses_latest_event_and_skips_deleted_accounts() {
        let m = monitor();
        let ids: HashSet<u64> = [1].into();
        // 同一批里先无后有：以最后一次为准，不通知
        assert!(
            m.no_claude_alerts_due(&[model_event(1, false), model_event(1, true)], &ids)
                .is_empty()
        );
        // 同一批里重复出现只通知一次
        assert_eq!(
            m.no_claude_alerts_due(&[model_event(1, false), model_event(1, false)], &ids)
                .len(),
            1
        );
        // 事件到达前账号已被删除
        assert!(
            m.no_claude_alerts_due(&[model_event(9, false)], &ids)
                .is_empty()
        );

        // 账号删除后丢弃标记
        m.mark_no_claude_alerted([1], 1_000, 1);
        m.no_claude_alerts_due(&[], &HashSet::new());
        assert_eq!(
            m.no_claude_alerts_due(&[model_event(1, false)], &ids).len(),
            1
        );
    }

    #[test]
    fn usage_and_no_claude_marks_are_independent() {
        let m = monitor();
        let ids: HashSet<u64> = [1].into();
        m.mark_usage_sent(
            &m.usage_alerts_due(&[sample(1, 95.)], &ids, &[90.])[0],
            1000,
        );
        assert_eq!(
            m.no_claude_alerts_due(&[model_event(1, false)], &ids).len(),
            1
        );
        m.mark_no_claude_alerted([1], 1_000, 1);
        // 用量回落只重新武装用量告警
        m.usage_alerts_due(&[sample(1, 10.0)], &ids, &[90.0]);
        assert!(
            m.no_claude_alerts_due(&[model_event(1, false)], &ids)
                .is_empty()
        );
    }

    #[test]
    fn alert_state_file_reads_legacy_usage_only_format() {
        let legacy = AlertMarks::parse(r#"{"7": {"alertedAt": 123}}"#);
        assert!(legacy.usage.contains_key(&7));
        assert!(legacy.no_claude.is_empty());

        let current = AlertMarks::parse(r#"{"usage": {}, "noClaude": {"3": {"alertedAt": 1}}}"#);
        assert!(current.usage.is_empty());
        assert!(current.no_claude.contains_key(&3));

        assert!(AlertMarks::parse("not json").usage.is_empty());
    }

    #[test]
    fn no_claude_marks_persist_across_restart() {
        let dir = std::env::temp_dir().join(format!("kiro-monitor-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("monitor_alert_state.json");

        let m = Monitor::new(MonitorConfig::default(), Some(path.clone()), 0);
        m.mark_no_claude_alerted([5], 123, 1);
        m.mark_usage_sent(
            &m.usage_alerts_due(&[sample(6, 99.)], &[6].into(), &[90.])[0],
            123,
        );
        drop(m);

        let m = Monitor::new(MonitorConfig::default(), Some(path), 0);
        let ids: HashSet<u64> = [5, 6].into();
        assert!(
            m.no_claude_alerts_due(&[model_event(5, false)], &ids)
                .is_empty()
        );
        assert!(
            m.usage_alerts_due(&[sample(6, 99.0)], &ids, &[90.0])
                .is_empty()
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn no_claude_notification_keeps_accounts_without_usage_and_caps_list() {
        let mut samples: Vec<_> = (1..=25)
            .map(|id| NoClaudeSample {
                id,
                email: None,
                created_at: None,
                usage: None,
            })
            .collect();
        samples[0].created_at = Some("2026-12-22T20:35:42Z".into());
        samples[1].created_at = Some("invalid".into());
        samples[1].usage = Some(UsageSummary {
            used: 0.0,
            limit: 0.0,
            percentage: 0.0,
        });
        samples[2].usage = Some(sample(3, 101.26).usage);
        let n = no_claude_notification(&samples, 0);
        assert_eq!(n.lines[0], "当前 Claude 可用账号：0 个。");
        assert!(n.lines[1].contains("25 个账号"));
        assert_eq!(
            n.lines[2],
            "#1 未知邮箱：用量暂不可用，创建时间：2026-12-23 04:35。"
        );
        assert_eq!(n.lines[3], "#2 未知邮箱：用量暂不可用，创建时间：未知。");
        assert_eq!(
            n.lines[4],
            "#3 未知邮箱：101.26 / 100（101.3%），创建时间：未知。"
        );
        assert_eq!(n.lines.len(), 2 + MAX_ACCOUNTS_PER_MESSAGE + 1);
        assert!(n.lines.last().unwrap().contains("其余 5 个"));

        let zero = no_claude_notification(&[], 0);
        assert_eq!(zero.title, "kiro.rs Claude 可用账号为 0");
        assert_eq!(zero.lines, ["当前 Claude 可用账号：0 个。"]);
    }

    #[test]
    fn usage_notification_caps_listed_accounts() {
        let samples: Vec<UsageSample> = (1..=25).map(|i| sample(i, 95.0)).collect();
        let n = usage_notification(&samples, 90.0, false);
        assert_eq!(n.lines.len(), 1 + MAX_ACCOUNTS_PER_MESSAGE + 1);
        assert!(n.lines[0].contains("25 个账号") && n.lines[0].contains("90%"));
        assert!(n.lines[1].contains("#1 u1@example.com：95 / 100（95.0%）"));
        assert!(n.lines.last().unwrap().contains("其余 5 个"));
    }
}
