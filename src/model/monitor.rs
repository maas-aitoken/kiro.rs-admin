//! 监控通知配置
//!
//! 监控账号用量、Claude 可用性和成功请求间隔。
//! 通知通过企业微信 / 飞书 / 钉钉的群机器人 webhook 发送。

use chrono::NaiveTime;
use serde::{Deserialize, Serialize};

/// 通知渠道上限
pub const MAX_CHANNELS: usize = 10;
/// 空闲阈值档位上限
pub const MAX_IDLE_THRESHOLDS: usize = 10;
/// 免打扰时段上限
pub const MAX_QUIET_PERIODS: usize = 10;
/// 单个空闲阈值上限（分钟）：7 天
pub const MAX_IDLE_THRESHOLD_MINUTES: u64 = 7 * 24 * 60;

/// 群机器人类型
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NotifyChannelKind {
    /// 企业微信群机器人
    Wecom,
    /// 飞书自定义机器人
    Feishu,
    /// 钉钉自定义机器人
    Dingtalk,
}

impl NotifyChannelKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Wecom => "企业微信",
            Self::Feishu => "飞书",
            Self::Dingtalk => "钉钉",
        }
    }
}

/// 同一类型的告警和恢复通知使用相同的渠道。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MonitorAlertType {
    Usage,
    NoClaude,
    Idle,
}

impl MonitorAlertType {
    pub fn all() -> Vec<Self> {
        vec![Self::Usage, Self::NoClaude, Self::Idle]
    }
}

/// 一个通知渠道（一个群机器人）
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotifyChannel {
    /// 渠道 ID（服务端生成，前端编辑时用来定位已保存的 webhook / 密钥）
    pub id: String,
    pub kind: NotifyChannelKind,
    /// 备注名
    #[serde(default)]
    pub name: String,
    /// 机器人 webhook 地址（含 key / access_token，属于敏感信息）
    pub webhook_url: String,
    /// 加签密钥（飞书「签名校验」/ 钉钉「加签」；企业微信不使用）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// 旧版配置未指定时继续接收全部告警
    #[serde(default = "MonitorAlertType::all")]
    pub alert_types: Vec<MonitorAlertType>,
}

/// 免打扰时段（服务器本地时区，`HH:MM`）。`start > end` 表示跨零点。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuietPeriod {
    pub start: String,
    pub end: String,
}

impl QuietPeriod {
    /// 解析为 (start, end)；格式不合法或首尾相同返回 None
    pub fn parse(&self) -> Option<(NaiveTime, NaiveTime)> {
        let start = NaiveTime::parse_from_str(self.start.trim(), "%H:%M").ok()?;
        let end = NaiveTime::parse_from_str(self.end.trim(), "%H:%M").ok()?;
        (start != end).then_some((start, end))
    }

    /// 给定时刻是否落在该时段内（含 start，不含 end）
    pub fn contains(&self, t: NaiveTime) -> bool {
        match self.parse() {
            Some((start, end)) if start < end => t >= start && t < end,
            Some((start, end)) => t >= start || t < end,
            None => false,
        }
    }
}

/// 监控通知配置
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorConfig {
    /// 总开关
    #[serde(default)]
    pub enabled: bool,
    /// 通知渠道
    #[serde(default)]
    pub channels: Vec<NotifyChannel>,
    /// 用量告警开关
    #[serde(default = "default_true")]
    pub usage_alert_enabled: bool,
    /// 用量告警阈值（百分比，1..=100）
    #[serde(
        default = "default_usage_thresholds_percent",
        alias = "usageThresholdPercent",
        deserialize_with = "read_usage_thresholds"
    )]
    pub usage_thresholds_percent: Vec<f64>,
    /// 无 Claude 模型告警开关：拉取或刷新模型列表时发现账号没有 Claude 模型
    #[serde(default = "default_true")]
    pub no_claude_alert_enabled: bool,
    /// 无请求告警开关
    #[serde(default = "default_true")]
    pub idle_alert_enabled: bool,
    /// 无请求告警的多级阈值（分钟，升序去重）
    #[serde(default = "default_idle_thresholds_minutes")]
    pub idle_thresholds_minutes: Vec<u64>,
    /// 免打扰时段；默认为空，即全时段通知
    #[serde(default)]
    pub quiet_periods: Vec<QuietPeriod>,
}

fn default_true() -> bool {
    true
}

fn default_usage_thresholds_percent() -> Vec<f64> {
    vec![80.0, 90.0, 100.0]
}

pub fn read_usage_thresholds<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<f64>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Levels {
        Legacy(f64),
        Multiple(Vec<f64>),
    }
    Ok(match Levels::deserialize(d)? {
        Levels::Legacy(90.0) => default_usage_thresholds_percent(),
        Levels::Legacy(value) => vec![value],
        Levels::Multiple(values) => values,
    })
}

fn default_idle_thresholds_minutes() -> Vec<u64> {
    vec![10, 30]
}

impl Default for MonitorConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            channels: Vec::new(),
            usage_alert_enabled: true,
            usage_thresholds_percent: default_usage_thresholds_percent(),
            no_claude_alert_enabled: true,
            idle_alert_enabled: true,
            idle_thresholds_minutes: default_idle_thresholds_minutes(),
            quiet_periods: Vec::new(),
        }
    }
}

impl MonitorConfig {
    pub fn alert_active_at(&self, alert_type: MonitorAlertType, time: NaiveTime) -> bool {
        self.enabled
            && match alert_type {
                MonitorAlertType::Usage => self.usage_alert_enabled,
                MonitorAlertType::NoClaude => self.no_claude_alert_enabled,
                MonitorAlertType::Idle => self.idle_alert_enabled,
            }
            && !self.is_quiet_at(time)
    }

    /// 只投递到显式接收该类型的启用渠道，无匹配时不回退到其它机器人。
    pub fn channels_for(
        &self,
        alert_type: MonitorAlertType,
        time: NaiveTime,
    ) -> Vec<NotifyChannel> {
        if !self.alert_active_at(alert_type, time) {
            return Vec::new();
        }
        self.channels
            .iter()
            .filter(|c| c.enabled && c.alert_types.contains(&alert_type))
            .cloned()
            .collect()
    }

    /// 给定本地时刻是否处于免打扰时段
    pub fn is_quiet_at(&self, t: NaiveTime) -> bool {
        self.quiet_periods.iter().any(|p| p.contains(t))
    }

    /// 归一化（阈值排序去重、去空白）并校验；返回的错误信息可直接展示给用户
    pub fn normalize_and_validate(&mut self) -> Result<(), String> {
        self.usage_thresholds_percent.sort_by(f64::total_cmp);
        self.usage_thresholds_percent.dedup();
        if !(1..=3).contains(&self.usage_thresholds_percent.len()) {
            return Err("用量阈值需要设置 1 至 3 档".into());
        }
        if self
            .usage_thresholds_percent
            .iter()
            .any(|v| !(1.0..=100.0).contains(v))
        {
            return Err("用量阈值必须在 1 到 100 之间".to_string());
        }

        self.idle_thresholds_minutes.sort_unstable();
        self.idle_thresholds_minutes.dedup();
        if self.idle_thresholds_minutes.len() > MAX_IDLE_THRESHOLDS {
            return Err(format!("无请求阈值最多 {} 档", MAX_IDLE_THRESHOLDS));
        }
        if let Some(bad) = self
            .idle_thresholds_minutes
            .iter()
            .find(|m| !(1..=MAX_IDLE_THRESHOLD_MINUTES).contains(*m))
        {
            return Err(format!(
                "无请求阈值必须在 1 到 {} 分钟之间: {}",
                MAX_IDLE_THRESHOLD_MINUTES, bad
            ));
        }
        if self.idle_alert_enabled && self.idle_thresholds_minutes.is_empty() {
            return Err("开启无请求告警时至少需要一个阈值".to_string());
        }

        if self.quiet_periods.len() > MAX_QUIET_PERIODS {
            return Err(format!("免打扰时段最多 {} 个", MAX_QUIET_PERIODS));
        }
        for p in &mut self.quiet_periods {
            p.start = p.start.trim().to_string();
            p.end = p.end.trim().to_string();
            if p.parse().is_none() {
                return Err(format!(
                    "免打扰时段格式应为 HH:MM 且起止时间不能相同: {} - {}",
                    p.start, p.end
                ));
            }
        }

        if self.channels.len() > MAX_CHANNELS {
            return Err(format!("通知渠道最多 {} 个", MAX_CHANNELS));
        }
        for c in &mut self.channels {
            c.name = c.name.trim().to_string();
            c.webhook_url = c.webhook_url.trim().to_string();
            c.secret = c
                .secret
                .take()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let label = c.kind.label();
            c.alert_types.sort_unstable();
            c.alert_types.dedup();
            if c.alert_types.is_empty() {
                return Err(format!("{} 渠道至少要选择一种告警", label));
            }
            if !c.webhook_url.starts_with("https://") || c.webhook_url.len() <= "https://".len() {
                return Err(format!("{} 渠道的 webhook 地址必须以 https:// 开头", label));
            }
            if c.webhook_url
                .chars()
                .any(|ch| ch.is_whitespace() || ch.is_control())
            {
                return Err(format!("{} 渠道的 webhook 地址包含非法字符", label));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: &str) -> NaiveTime {
        NaiveTime::parse_from_str(s, "%H:%M").unwrap()
    }

    fn period(start: &str, end: &str) -> QuietPeriod {
        QuietPeriod {
            start: start.to_string(),
            end: end.to_string(),
        }
    }

    #[test]
    fn defaults_have_no_quiet_periods_and_two_idle_levels() {
        let cfg: MonitorConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(cfg, MonitorConfig::default());
        assert!(!cfg.enabled);
        assert_eq!(cfg.usage_thresholds_percent, vec![80.0, 90.0, 100.0]);
        assert!(cfg.no_claude_alert_enabled);
        assert_eq!(cfg.idle_thresholds_minutes, vec![10, 30]);
        assert!(cfg.quiet_periods.is_empty());
        assert!(!cfg.is_quiet_at(t("03:00")));
    }

    #[test]
    fn channel_subscriptions_split_usage_without_fallback() {
        use MonitorAlertType::*;
        let mut cfg: MonitorConfig = serde_json::from_value(serde_json::json!({
            "enabled": true,
            "channels": [
                {"id": "ops", "kind": "feishu", "webhookUrl": "https://example.com/ops"},
                {"id": "quota", "kind": "feishu", "webhookUrl": "https://example.com/quota",
                 "alertTypes": ["usage", "usage"]}
            ]
        }))
        .unwrap();
        // 旧配置默认保留所有类型。
        assert_eq!(cfg.channels[0].alert_types, MonitorAlertType::all());
        cfg.channels[0].alert_types = vec![NoClaude, Idle];
        cfg.normalize_and_validate().unwrap();
        assert_eq!(cfg.channels[1].alert_types, [Usage]);
        let now = t("10:00");
        assert_eq!(cfg.channels_for(Usage, now), cfg.channels[1..]);
        assert_eq!(cfg.channels_for(NoClaude, now), cfg.channels[..1]);
        assert_eq!(cfg.channels_for(Idle, now), cfg.channels[..1]);

        cfg.channels[1].enabled = false;
        assert!(cfg.channels_for(Usage, now).is_empty());
        cfg.no_claude_alert_enabled = false;
        assert!(cfg.channels_for(NoClaude, now).is_empty());
        cfg.quiet_periods = vec![period("09:00", "11:00")];
        assert!(cfg.channels_for(Idle, now).is_empty());
        cfg.channels[0].alert_types.clear();
        assert!(cfg.normalize_and_validate().is_err());
    }

    #[test]
    fn usage_levels_support_legacy_and_validate() {
        for (value, expected) in [("90", vec![80., 90., 100.]), ("75", vec![75.])] {
            let cfg: MonitorConfig =
                serde_json::from_str(&format!(r#"{{"usageThresholdPercent":{value}}}"#)).unwrap();
            assert_eq!(cfg.usage_thresholds_percent, expected);
        }
        let mut cfg = MonitorConfig::default();
        cfg.usage_thresholds_percent = vec![100., 80., 80.];
        cfg.normalize_and_validate().unwrap();
        assert_eq!(cfg.usage_thresholds_percent, vec![80., 100.]);
        cfg.usage_thresholds_percent = vec![10., 20., 30., 40.];
        assert!(cfg.normalize_and_validate().is_err());
    }

    #[test]
    fn quiet_period_same_day() {
        let p = period("12:00", "13:30");
        assert!(p.contains(t("12:00")));
        assert!(p.contains(t("13:29")));
        assert!(!p.contains(t("13:30")));
        assert!(!p.contains(t("11:59")));
    }

    #[test]
    fn quiet_period_across_midnight() {
        let p = period("23:00", "08:00");
        assert!(p.contains(t("23:00")));
        assert!(p.contains(t("00:00")));
        assert!(p.contains(t("07:59")));
        assert!(!p.contains(t("08:00")));
        assert!(!p.contains(t("22:59")));
    }

    #[test]
    fn validate_sorts_and_dedups_idle_thresholds() {
        let mut cfg = MonitorConfig {
            idle_thresholds_minutes: vec![30, 10, 30, 60],
            ..Default::default()
        };
        cfg.normalize_and_validate().unwrap();
        assert_eq!(cfg.idle_thresholds_minutes, vec![10, 30, 60]);
    }

    #[test]
    fn validate_rejects_bad_values() {
        let mut cfg = MonitorConfig {
            usage_thresholds_percent: vec![0.0],
            ..Default::default()
        };
        assert!(cfg.normalize_and_validate().is_err());

        let mut cfg = MonitorConfig {
            idle_thresholds_minutes: vec![0],
            ..Default::default()
        };
        assert!(cfg.normalize_and_validate().is_err());

        let mut cfg = MonitorConfig {
            idle_thresholds_minutes: vec![],
            ..Default::default()
        };
        assert!(cfg.normalize_and_validate().is_err());

        let mut cfg = MonitorConfig {
            quiet_periods: vec![period("8:00", "25:00")],
            ..Default::default()
        };
        assert!(cfg.normalize_and_validate().is_err());

        let mut cfg = MonitorConfig {
            quiet_periods: vec![period("08:00", "08:00")],
            ..Default::default()
        };
        assert!(cfg.normalize_and_validate().is_err());

        let mut cfg = MonitorConfig {
            channels: vec![NotifyChannel {
                id: "a".into(),
                kind: NotifyChannelKind::Wecom,
                name: String::new(),
                webhook_url: "http://example.com/hook".into(),
                secret: None,
                enabled: true,
                alert_types: MonitorAlertType::all(),
            }],
            ..Default::default()
        };
        assert!(cfg.normalize_and_validate().is_err());
    }

    #[test]
    fn validate_trims_channel_fields_and_drops_empty_secret() {
        let mut cfg = MonitorConfig {
            channels: vec![NotifyChannel {
                id: "a".into(),
                kind: NotifyChannelKind::Dingtalk,
                name: "  值班群 ".into(),
                webhook_url: " https://oapi.dingtalk.com/robot/send?access_token=x ".into(),
                secret: Some("  ".into()),
                enabled: true,
                alert_types: MonitorAlertType::all(),
            }],
            ..Default::default()
        };
        cfg.normalize_and_validate().unwrap();
        assert_eq!(cfg.channels[0].name, "值班群");
        assert_eq!(
            cfg.channels[0].webhook_url,
            "https://oapi.dingtalk.com/robot/send?access_token=x"
        );
        assert_eq!(cfg.channels[0].secret, None);
    }
}
