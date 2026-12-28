//! conversationId 观测与限制，按凭据（账号）维护。
//!
//! - 总开关 `conversationControl.enabled` 默认关闭。关闭时每个挂点只读一次原子布尔就返回，
//!   不加锁、不分配，请求走原有路径，会话 ID 不变。
//! - 开启后 `mode` 决定行为：`observe` 只统计（含「按当前上限会被拒绝」的次数），
//!   `gate` 拒绝超出新增上限的「新」conversationId，本凭据 24 小时内见过的 ID 一律放行。
//!   gate 模式下上游判定 model_restricted 后不再换凭据重放，直接返回给客户端。
//! - v1 作用域只有单个凭据：共享凭据的所有用户共同计入该凭据的窗口，user（客户端 Key）
//!   只用于诊断。channel（本实例）与分组只做汇总观测，不参与限制。
//! - 被拒绝的请求不留下会话历史；这里不改写、不复用、不合并 conversationId。
//!
//! 与 PR #6 的 Claude 会话限制（`session_budget`）相互独立：那套按凭据配置、只看 Claude 模型；
//! 这里是全局配置、统计所有带 conversationId 的请求。
use crate::kiro::error::ErrorClass;
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const DAY: u32 = 86_400;
const RPM_WINDOW: Duration = Duration::from_secs(60);
/// 每个凭据最多保留的不同 ID、新增事件与 RPM 时间戳数量，超出时淘汰最旧的。
const CAPACITY: usize = 65_536;
/// 单个窗口上限的最大值：每个凭据最多记住 [`CAPACITY`] 个已接受的新 ID，更大的上限无法执行。
pub const MAX_LIMIT: u32 = CAPACITY as u32;
const TOP_USERS: usize = 20;

type Key = [u8; 16];

fn digest(conversation_id: &str) -> Key {
    Sha256::digest(conversation_id.as_bytes())[..16]
        .try_into()
        .expect("16-byte prefix of a SHA-256 digest")
}

struct WindowDef {
    label: &'static str,
    secs: u32,
    reason: &'static str,
}

/// 观测窗口，顺序与 [`Limits::as_array`] 一致。
const WINDOWS: [WindowDef; 5] = [
    WindowDef {
        label: "10m",
        secs: 600,
        reason: "conversation_new_10m",
    },
    WindowDef {
        label: "30m",
        secs: 1_800,
        reason: "conversation_new_30m",
    },
    WindowDef {
        label: "1h",
        secs: 3_600,
        reason: "conversation_new_1h",
    },
    WindowDef {
        label: "6h",
        secs: 21_600,
        reason: "conversation_new_6h",
    },
    WindowDef {
        label: "24h",
        secs: DAY,
        reason: "conversation_new_24h",
    },
];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    /// 只统计，不改变任何请求的结果
    #[default]
    Observe,
    /// 拒绝超出上限的新 ID；model_restricted 后不再换凭据重放
    Gate,
}

/// 状态与限制的作用域。v1 只支持单个凭据，其它取值在解析时报错。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Scope {
    #[default]
    Credential,
}

/// 单个凭据在各窗口内可接受的新 conversationId 数，0 表示不限。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Limits {
    pub new10m: u32,
    pub new30m: u32,
    pub new1h: u32,
    pub new6h: u32,
    pub new24h: u32,
}

impl Limits {
    fn as_array(&self) -> [u32; 5] {
        [
            self.new10m,
            self.new30m,
            self.new1h,
            self.new6h,
            self.new24h,
        ]
    }

    fn clamped(self) -> Self {
        Self {
            new10m: self.new10m.min(MAX_LIMIT),
            new30m: self.new30m.min(MAX_LIMIT),
            new1h: self.new1h.min(MAX_LIMIT),
            new6h: self.new6h.min(MAX_LIMIT),
            new24h: self.new24h.min(MAX_LIMIT),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Config {
    pub enabled: bool,
    pub mode: Mode,
    pub scope: Scope,
    pub limits: Limits,
}

impl Config {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// 各窗口上限必须在 0..=[`MAX_LIMIT`] 内，超出的上限永远不会生效。
    pub fn validate(&self) -> Result<(), String> {
        match self.limits.as_array().into_iter().find(|v| *v > MAX_LIMIT) {
            Some(v) => Err(format!("limits 每项必须在 0..={} 内: {}", MAX_LIMIT, v)),
            None => Ok(()),
        }
    }

    pub fn apply(&mut self, patch: Patch) {
        self.enabled = patch.enabled.unwrap_or(self.enabled);
        self.mode = patch.mode.unwrap_or(self.mode);
        self.scope = patch.scope.unwrap_or(self.scope);
        if let Some(l) = patch.limits {
            let cur = &mut self.limits;
            cur.new10m = l.new10m.unwrap_or(cur.new10m);
            cur.new30m = l.new30m.unwrap_or(cur.new30m);
            cur.new1h = l.new1h.unwrap_or(cur.new1h);
            cur.new6h = l.new6h.unwrap_or(cur.new6h);
            cur.new24h = l.new24h.unwrap_or(cur.new24h);
        }
    }
}

/// Admin API 局部更新：未传的字段保持原值。
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Patch {
    pub enabled: Option<bool>,
    pub mode: Option<Mode>,
    pub scope: Option<Scope>,
    pub limits: Option<LimitsPatch>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct LimitsPatch {
    pub new10m: Option<u32>,
    pub new30m: Option<u32>,
    pub new1h: Option<u32>,
    pub new6h: Option<u32>,
    pub new24h: Option<u32>,
}

/// conversationId 的来源（与 trace 的 `sessionSource` 同义）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Source {
    /// 客户端提供：`metadata.user_id` 或会话请求头
    Client,
    /// 按内容派生
    Derived,
    #[default]
    Unknown,
}

/// 请求入口已知的身份信息，只用于统计和诊断，不参与限制。
#[derive(Debug, Clone, Copy, Default)]
pub struct RequestIdentity {
    pub source: Source,
    /// 客户端 Key id（0 = master apiKey）
    pub user: Option<u64>,
}

/// 按错误类别分开的计数。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorCounts {
    pub local_rpm: u64,
    pub concurrency: u64,
    pub local_limit: u64,
    pub upstream429: u64,
    pub model_restricted: u64,
}

impl ErrorCounts {
    fn add(&mut self, class: ErrorClass) {
        *match class {
            ErrorClass::LocalRpm => &mut self.local_rpm,
            ErrorClass::Concurrency => &mut self.concurrency,
            ErrorClass::LocalLimit => &mut self.local_limit,
            ErrorClass::Upstream429 => &mut self.upstream429,
            ErrorClass::ModelRestricted => &mut self.model_restricted,
        } += 1;
    }

    fn merge(&mut self, other: &Self) {
        self.local_rpm += other.local_rpm;
        self.concurrency += other.concurrency;
        self.local_limit += other.local_limit;
        self.upstream429 += other.upstream429;
        self.model_restricted += other.model_restricted;
    }
}

/// 单个窗口内的新 ID 统计。`acceptedNew` 包含 observe 模式下 `wouldRejectNew` 的请求。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowStats {
    pub window: &'static str,
    pub secs: u32,
    /// 本窗口的新增上限（0 = 不限）
    pub limit: u32,
    pub observed_new: u64,
    pub accepted_new: u64,
    pub rejected_new: u64,
    pub would_reject_new: u64,
    pub client_new: u64,
    pub derived_new: u64,
    /// 窗口内有请求的不同 ID 数
    pub active: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GateReasonCount {
    pub reason: &'static str,
    pub rejected: u64,
    pub would_reject: u64,
}

/// 按客户端 Key 拆分的最近 24 小时新 ID，只用于诊断。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UserStats {
    /// 客户端 Key id，null 表示入口未提供
    pub key_id: Option<u64>,
    pub observed_new24h: u64,
    pub accepted_new24h: u64,
    pub rejected_new24h: u64,
    pub would_reject_new24h: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialStats {
    pub id: u64,
    /// 最近 24 小时内在本凭据出现过的不同 ID 数（已有 ID 的判定范围）
    pub known24h: u64,
    pub windows: Vec<WindowStats>,
    pub inflight_requests: u64,
    /// 有在途请求的不同 ID 数（会话并发）
    pub inflight_conversations: u64,
    pub peak_inflight_requests: u64,
    pub peak_inflight_conversations: u64,
    /// 最近 60 秒准入的请求数
    pub rpm: u64,
    pub gate_reasons: Vec<GateReasonCount>,
    pub last_gate_reason: Option<&'static str>,
    pub last_gate_ago_secs: Option<u64>,
    /// 本凭据上每次尝试的拒绝 / 失败，按类别计
    pub errors: ErrorCounts,
    /// 已经发往其它凭据上游的请求又改由本凭据重发的次数
    pub replays_in: u64,
    /// gate：model_restricted 后直接返回、没有换凭据的次数
    pub model_restricted_stops: u64,
    /// observe：同样情况下按旧逻辑继续换凭据的次数
    pub model_restricted_would_stop: u64,
    pub evictions: u64,
    pub users: Vec<UserStats>,
}

/// 多个凭据的汇总（各凭据之和）。一个会话经过多个凭据时，每个凭据各计一次。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AggregateStats {
    pub credentials: u64,
    pub known24h: u64,
    pub windows: Vec<WindowStats>,
    pub inflight_requests: u64,
    pub inflight_conversations: u64,
    pub rpm: u64,
    pub gate_reasons: Vec<GateReasonCount>,
    pub errors: ErrorCounts,
    pub replays_in: u64,
    pub model_restricted_stops: u64,
    pub model_restricted_would_stop: u64,
    pub evictions: u64,
    pub users: Vec<UserStats>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupStats {
    pub group: String,
    #[serde(flatten)]
    pub stats: AggregateStats,
}

/// `GET /api/admin/config/conversation-control` 的响应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub config: Config,
    /// 本实例所有凭据的汇总，只做观测
    pub channel: AggregateStats,
    pub groups: Vec<GroupStats>,
    pub credentials: Vec<CredentialStats>,
    /// 最终返回给客户端的错误，按类别计
    pub final_errors: ErrorCounts,
}

fn within(now: Instant, then: Instant, secs: u32) -> bool {
    now.saturating_duration_since(then) < Duration::from_secs(secs.into())
}

fn remaining(now: Instant, then: Instant, secs: u32) -> u64 {
    u64::from(secs)
        .saturating_sub(now.saturating_duration_since(then).as_secs())
        .max(1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Accepted,
    /// observe 模式下超限但已放行
    WouldReject,
    Rejected,
}

#[derive(Debug)]
struct NewEvent {
    at: Instant,
    key: Key,
    user: Option<u64>,
    source: Source,
    outcome: Outcome,
    /// 命中的窗口下标（超限时）
    reason: Option<usize>,
}

#[derive(Debug)]
struct Known {
    last: Instant,
    inflight: u64,
    /// 每次（重新）记住这个 ID 时更新。ID 被淘汰后又进来时，旧准入的释放不会扣到新记录上。
    generation: u64,
}

#[derive(Debug, Default)]
struct CredentialState {
    known: HashMap<Key, Known>,
    next_generation: u64,
    /// 按最近一次请求时间排序，用于过期和活跃数
    recent: BTreeSet<(Instant, Key)>,
    /// 最近 24 小时观测到的新 ID（含被拒绝的），按时间排序
    events: VecDeque<NewEvent>,
    /// 最近 24 小时已接受的新 ID 的时间，gate 按它计数
    accepted: VecDeque<Instant>,
    /// 最近 60 秒准入的请求
    requests: VecDeque<Instant>,
    inflight_requests: u64,
    inflight_conversations: u64,
    peak_inflight_requests: u64,
    peak_inflight_conversations: u64,
    gate_rejected: [u64; 5],
    gate_would_reject: [u64; 5],
    last_gate: Option<(&'static str, Instant)>,
    errors: ErrorCounts,
    replays_in: u64,
    model_restricted_stops: u64,
    model_restricted_would_stop: u64,
    evictions: u64,
}

impl CredentialState {
    fn prune(&mut self, now: Instant) {
        while let Some(&(t, key)) = self.recent.first() {
            if within(now, t, DAY) {
                break;
            }
            self.forget(t, key);
        }
        while self.events.front().is_some_and(|e| !within(now, e.at, DAY)) {
            self.events.pop_front();
        }
        while self.accepted.front().is_some_and(|t| !within(now, *t, DAY)) {
            self.accepted.pop_front();
        }
        while self
            .requests
            .front()
            .is_some_and(|t| now.saturating_duration_since(*t) >= RPM_WINDOW)
        {
            self.requests.pop_front();
        }
    }

    /// 删除一个已知 ID（过期或容量淘汰）。它仍在途的请求一并扣掉，之后的释放找不到它就不再扣。
    fn forget(&mut self, last: Instant, key: Key) {
        self.recent.remove(&(last, key));
        if let Some(k) = self.known.remove(&key)
            && k.inflight > 0
        {
            self.inflight_requests -= k.inflight;
            self.inflight_conversations -= 1;
        }
    }

    fn push_event(&mut self, event: NewEvent) {
        if self.events.len() >= CAPACITY {
            self.events.pop_front();
        }
        self.events.push_back(event);
    }

    /// 各窗口内已接受的新 ID 达到上限时，返回等待最久的那条规则（窗口下标，秒数）。
    /// 第 N 新的已接受 ID 移出窗口后才有空位，即使运维刚刚调低了上限。
    fn over_limit(&self, limits: [u32; 5], now: Instant) -> Option<(usize, u64)> {
        let mut hit: Option<(usize, u64)> = None;
        for (i, (limit, w)) in limits.into_iter().zip(&WINDOWS).enumerate() {
            let Some(idx) = (limit > 0)
                .then(|| self.accepted.len().checked_sub(limit as usize))
                .flatten()
            else {
                continue;
            };
            let t = self.accepted[idx];
            if within(now, t, w.secs) {
                let wait = remaining(now, t, w.secs);
                if hit.is_none_or(|(_, prev)| wait > prev) {
                    hit = Some((i, wait));
                }
            }
        }
        hit
    }

    /// 准入一个请求。只有本凭据 24 小时内没见过的 ID 会被比较上限；被拒绝时不留下会话历史。
    /// `replay` 表示请求已经发往过其它凭据的上游（进行中的对话换号重试）：不按新会话拦截，
    /// 仍计入本凭据的新增统计。成功时返回该 ID 之前的最近活跃时间（新 ID 为 None）和
    /// 记录代次，供释放和回滚使用。
    fn admit(
        &mut self,
        cfg: &Config,
        key: Key,
        ident: RequestIdentity,
        replay: bool,
        now: Instant,
    ) -> Result<(Option<Instant>, u64), (&'static str, u64)> {
        self.prune(now);
        let prev = self.known.get(&key).map(|k| k.last);
        if let Some(prev) = prev {
            self.recent.remove(&(prev, key));
        } else {
            let hit = if replay {
                None
            } else {
                self.over_limit(cfg.limits.as_array(), now)
            };
            let mut event = NewEvent {
                at: now,
                key,
                user: ident.user,
                source: ident.source,
                outcome: Outcome::Accepted,
                reason: hit.map(|(i, _)| i),
            };
            if let Some((i, wait)) = hit {
                self.last_gate = Some((WINDOWS[i].reason, now));
                if cfg.mode == Mode::Gate {
                    self.gate_rejected[i] += 1;
                    self.errors.add(ErrorClass::LocalLimit);
                    event.outcome = Outcome::Rejected;
                    self.push_event(event);
                    return Err((WINDOWS[i].reason, wait));
                }
                self.gate_would_reject[i] += 1;
                event.outcome = Outcome::WouldReject;
            }
            self.push_event(event);
            if self.accepted.len() >= CAPACITY {
                self.accepted.pop_front();
            }
            self.accepted.push_back(now);
            if self.known.len() >= CAPACITY
                && let Some(&(t, oldest)) = self.recent.first()
            {
                self.forget(t, oldest);
                self.evictions += 1;
            }
        }
        if !self.known.contains_key(&key) {
            self.next_generation += 1;
        }
        let entry = self.known.entry(key).or_insert(Known {
            last: now,
            inflight: 0,
            generation: self.next_generation,
        });
        let generation = entry.generation;
        entry.last = now;
        entry.inflight += 1;
        if entry.inflight == 1 {
            self.inflight_conversations += 1;
        }
        self.recent.insert((now, key));
        self.inflight_requests += 1;
        self.peak_inflight_requests = self.peak_inflight_requests.max(self.inflight_requests);
        self.peak_inflight_conversations = self
            .peak_inflight_conversations
            .max(self.inflight_conversations);
        if self.requests.len() >= CAPACITY {
            self.requests.pop_front();
        }
        self.requests.push_back(now);
        Ok((prev, generation))
    }

    fn release(&mut self, key: Key, generation: u64) {
        if let Some(k) = self.known.get_mut(&key)
            && k.generation == generation
            && k.inflight > 0
        {
            k.inflight -= 1;
            self.inflight_requests -= 1;
            if k.inflight == 0 {
                self.inflight_conversations -= 1;
            }
        }
    }

    /// 撤销一次准入：请求最终没有发往上游（本地预算拒绝、token 刷新失败、客户端断开等）。
    /// 期间同一会话又有请求用到这条记录时，只释放在途计数、保留记录。
    fn rollback(&mut self, key: Key, at: Instant, prev: Option<Instant>, generation: u64) {
        self.release(key, generation);
        if let Some(pos) = self.requests.iter().rposition(|t| *t == at) {
            self.requests.remove(pos);
        }
        if !self
            .known
            .get(&key)
            .is_some_and(|k| k.generation == generation && k.last == at && k.inflight == 0)
        {
            return;
        }
        self.recent.remove(&(at, key));
        if let Some(prev) = prev {
            if let Some(k) = self.known.get_mut(&key) {
                k.last = prev;
            }
            self.recent.insert((prev, key));
            return;
        }
        self.known.remove(&key);
        if let Some(pos) = self.accepted.iter().rposition(|t| *t == at) {
            self.accepted.remove(pos);
        }
        if let Some(pos) = self.events.iter().rposition(|e| e.key == key && e.at == at)
            && let Some(event) = self.events.remove(pos)
            && let (Outcome::WouldReject, Some(i)) = (event.outcome, event.reason)
        {
            self.gate_would_reject[i] -= 1;
        }
    }

    /// 在锁内复制统计要用的数据；聚合在锁外做，不拖慢同一凭据上的准入。
    fn snapshot(&mut self, now: Instant) -> Snapshot {
        self.prune(now);
        Snapshot {
            known24h: self.known.len() as u64,
            events: self
                .events
                .iter()
                .map(|e| EventSample {
                    at: e.at,
                    user: e.user,
                    source: e.source,
                    outcome: e.outcome,
                })
                .collect(),
            recent: self.recent.iter().map(|(t, _)| *t).collect(),
            inflight_requests: self.inflight_requests,
            inflight_conversations: self.inflight_conversations,
            peak_inflight_requests: self.peak_inflight_requests,
            peak_inflight_conversations: self.peak_inflight_conversations,
            rpm: self.requests.len() as u64,
            gate_rejected: self.gate_rejected,
            gate_would_reject: self.gate_would_reject,
            last_gate: self.last_gate,
            errors: self.errors,
            replays_in: self.replays_in,
            model_restricted_stops: self.model_restricted_stops,
            model_restricted_would_stop: self.model_restricted_would_stop,
            evictions: self.evictions,
        }
    }

    #[cfg(test)]
    fn stats(&mut self, id: u64, cfg: &Config, now: Instant) -> CredentialStats {
        self.snapshot(now).stats(id, cfg, now)
    }
}

/// 新增事件中统计要用的字段。
#[derive(Debug, Clone, Copy)]
struct EventSample {
    at: Instant,
    user: Option<u64>,
    source: Source,
    outcome: Outcome,
}

/// 某一时刻单个凭据状态的副本，在锁外聚合成 [`CredentialStats`]。
#[derive(Debug)]
struct Snapshot {
    known24h: u64,
    /// 按时间排序
    events: Vec<EventSample>,
    /// 各已知 ID 的最近请求时间，升序
    recent: Vec<Instant>,
    inflight_requests: u64,
    inflight_conversations: u64,
    peak_inflight_requests: u64,
    peak_inflight_conversations: u64,
    rpm: u64,
    gate_rejected: [u64; 5],
    gate_would_reject: [u64; 5],
    last_gate: Option<(&'static str, Instant)>,
    errors: ErrorCounts,
    replays_in: u64,
    model_restricted_stops: u64,
    model_restricted_would_stop: u64,
    evictions: u64,
}

impl Snapshot {
    fn stats(&self, id: u64, cfg: &Config, now: Instant) -> CredentialStats {
        let windows = WINDOWS
            .iter()
            .zip(cfg.limits.as_array())
            .map(|(w, limit)| {
                let mut s = WindowStats {
                    window: w.label,
                    secs: w.secs,
                    limit,
                    ..Default::default()
                };
                let start = self.events.partition_point(|e| !within(now, e.at, w.secs));
                for e in &self.events[start..] {
                    s.observed_new += 1;
                    match e.outcome {
                        Outcome::Accepted => s.accepted_new += 1,
                        Outcome::WouldReject => {
                            s.accepted_new += 1;
                            s.would_reject_new += 1;
                        }
                        Outcome::Rejected => s.rejected_new += 1,
                    }
                    match e.source {
                        Source::Client => s.client_new += 1,
                        Source::Derived => s.derived_new += 1,
                        Source::Unknown => {}
                    }
                }
                s.active = self
                    .recent
                    .iter()
                    .rev()
                    .take_while(|t| within(now, **t, w.secs))
                    .count() as u64;
                s
            })
            .collect();
        let mut users: HashMap<Option<u64>, UserStats> = HashMap::new();
        for e in &self.events {
            let u = users.entry(e.user).or_insert_with(|| UserStats {
                key_id: e.user,
                ..Default::default()
            });
            u.observed_new24h += 1;
            match e.outcome {
                Outcome::Accepted => u.accepted_new24h += 1,
                Outcome::WouldReject => {
                    u.accepted_new24h += 1;
                    u.would_reject_new24h += 1;
                }
                Outcome::Rejected => u.rejected_new24h += 1,
            }
        }
        CredentialStats {
            id,
            known24h: self.known24h,
            windows,
            inflight_requests: self.inflight_requests,
            inflight_conversations: self.inflight_conversations,
            peak_inflight_requests: self.peak_inflight_requests,
            peak_inflight_conversations: self.peak_inflight_conversations,
            rpm: self.rpm,
            gate_reasons: gate_reasons(&self.gate_rejected, &self.gate_would_reject),
            last_gate_reason: self.last_gate.map(|(r, _)| r),
            last_gate_ago_secs: self
                .last_gate
                .map(|(_, t)| now.saturating_duration_since(t).as_secs()),
            errors: self.errors,
            replays_in: self.replays_in,
            model_restricted_stops: self.model_restricted_stops,
            model_restricted_would_stop: self.model_restricted_would_stop,
            evictions: self.evictions,
            // 完整列表：汇总后再截取前 TOP_USERS 个
            users: users.into_values().collect(),
        }
    }
}

fn gate_reasons(rejected: &[u64; 5], would_reject: &[u64; 5]) -> Vec<GateReasonCount> {
    WINDOWS
        .iter()
        .enumerate()
        .filter(|&(i, _)| rejected[i] + would_reject[i] > 0)
        .map(|(i, w)| GateReasonCount {
            reason: w.reason,
            rejected: rejected[i],
            would_reject: would_reject[i],
        })
        .collect()
}

fn top_users(mut users: Vec<UserStats>) -> Vec<UserStats> {
    users.sort_by(|a, b| {
        b.observed_new24h
            .cmp(&a.observed_new24h)
            .then(a.key_id.cmp(&b.key_id))
    });
    users.truncate(TOP_USERS);
    users
}

fn empty_windows(cfg: &Config) -> Vec<WindowStats> {
    WINDOWS
        .iter()
        .zip(cfg.limits.as_array())
        .map(|(w, limit)| WindowStats {
            window: w.label,
            secs: w.secs,
            limit,
            ..Default::default()
        })
        .collect()
}

fn merge_user(users: &mut HashMap<Option<u64>, UserStats>, u: &UserStats) {
    let t = users.entry(u.key_id).or_insert_with(|| UserStats {
        key_id: u.key_id,
        ..Default::default()
    });
    t.observed_new24h += u.observed_new24h;
    t.accepted_new24h += u.accepted_new24h;
    t.rejected_new24h += u.rejected_new24h;
    t.would_reject_new24h += u.would_reject_new24h;
}

fn aggregate<'a>(items: impl Iterator<Item = &'a CredentialStats>, cfg: &Config) -> AggregateStats {
    let mut agg = AggregateStats {
        windows: empty_windows(cfg),
        ..Default::default()
    };
    let (mut rejected, mut would_reject) = ([0u64; 5], [0u64; 5]);
    let mut users = HashMap::new();
    for s in items {
        agg.credentials += 1;
        agg.known24h += s.known24h;
        for (a, w) in agg.windows.iter_mut().zip(&s.windows) {
            a.observed_new += w.observed_new;
            a.accepted_new += w.accepted_new;
            a.rejected_new += w.rejected_new;
            a.would_reject_new += w.would_reject_new;
            a.client_new += w.client_new;
            a.derived_new += w.derived_new;
            a.active += w.active;
        }
        agg.inflight_requests += s.inflight_requests;
        agg.inflight_conversations += s.inflight_conversations;
        agg.rpm += s.rpm;
        agg.errors.merge(&s.errors);
        agg.replays_in += s.replays_in;
        agg.model_restricted_stops += s.model_restricted_stops;
        agg.model_restricted_would_stop += s.model_restricted_would_stop;
        agg.evictions += s.evictions;
        for g in &s.gate_reasons {
            if let Some(i) = WINDOWS.iter().position(|w| w.reason == g.reason) {
                rejected[i] += g.rejected;
                would_reject[i] += g.would_reject;
            }
        }
        for u in &s.users {
            merge_user(&mut users, u);
        }
    }
    agg.gate_reasons = gate_reasons(&rejected, &would_reject);
    agg.users = top_users(users.into_values().collect());
    agg
}

/// 一次准入占用的在途名额。请求即将发往上游时调用 [`Self::commit`]，之后 Drop 只释放在途名额；
/// 没有 commit 就被 Drop（本地预算拒绝、profileArn 或端点解析失败、客户端在排队时断开等）
/// 视为请求没有发出，撤销这次准入，不占用新增名额、不留下会话记录。
#[derive(Debug)]
pub struct Ticket {
    state: Arc<Mutex<CredentialState>>,
    key: Key,
    at: Instant,
    prev: Option<Instant>,
    generation: u64,
    committed: bool,
    done: bool,
}

impl Ticket {
    /// 请求即将发往上游：这次准入不再撤销。
    pub fn commit(&mut self) {
        self.committed = true;
    }

    pub fn rollback(mut self) {
        self.done = true;
        self.state
            .lock()
            .rollback(self.key, self.at, self.prev, self.generation);
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        let mut state = self.state.lock();
        if self.committed {
            state.release(self.key, self.generation);
        } else {
            state.rollback(self.key, self.at, self.prev, self.generation);
        }
    }
}

/// conversationId 观测与限制的入口，由 `MultiTokenManager` 持有。
#[derive(Debug, Default)]
pub struct ConversationControl {
    enabled: AtomicBool,
    config: RwLock<Config>,
    states: Mutex<HashMap<u64, Arc<Mutex<CredentialState>>>>,
    final_errors: Mutex<ErrorCounts>,
    /// 串行化配置更新（读取 → 合并 → 写盘 → 生效）
    updates: Mutex<()>,
}

impl ConversationControl {
    pub fn new(mut config: Config) -> Self {
        if let Err(e) = config.validate() {
            tracing::warn!(
                "conversationControl 配置无效（{}），超出的上限按 {} 执行",
                e,
                MAX_LIMIT
            );
            config.limits = config.limits.clamped();
        }
        Self {
            enabled: AtomicBool::new(config.enabled),
            config: RwLock::new(config),
            ..Default::default()
        }
    }

    /// 关闭时各挂点只做这一次读取。
    #[inline]
    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub fn config(&self) -> Config {
        *self.config.read()
    }

    /// 配置更新期间持有，避免并发的局部更新互相覆盖、内存与 config.json 不一致。
    pub fn lock_updates(&self) -> parking_lot::MutexGuard<'_, ()> {
        self.updates.lock()
    }

    /// 从开启切到关闭时丢弃全部状态。在途请求的名额释放到已脱离的状态上，不影响之后的统计。
    pub fn set_config(&self, config: Config) {
        let mut current = self.config.write();
        *current = config;
        let was_enabled = self.enabled.swap(config.enabled, Ordering::Relaxed);
        if was_enabled && !config.enabled {
            self.states.lock().clear();
            *self.final_errors.lock() = ErrorCounts::default();
        }
    }

    /// 取凭据状态。在 `states` 锁内再确认一次开关：开关在调用方检查之后被关闭并清空时，
    /// 不把新建的状态放回已清空的表里。
    fn state(&self, credential_id: u64) -> Option<Arc<Mutex<CredentialState>>> {
        let mut states = self.states.lock();
        self.is_enabled()
            .then(|| states.entry(credential_id).or_default().clone())
    }

    /// 在凭据 `credential_id` 上准入一个带 conversationId 的请求。关闭时直接返回 `Ok(None)`。
    /// gate 拒绝时返回 (原因, 建议等待秒数)，调用方跳过该凭据改选其它凭据（请求尚未发往上游）。
    /// `replay`：本请求已经发往过其它凭据的上游，换号重试时不按新会话拦截。
    pub fn admit(
        &self,
        credential_id: u64,
        conversation_id: &str,
        ident: RequestIdentity,
        replay: bool,
    ) -> Result<Option<Ticket>, (&'static str, u64)> {
        if !self.is_enabled() {
            return Ok(None);
        }
        let cfg = self.config();
        let key = digest(conversation_id);
        let Some(state) = self.state(credential_id) else {
            return Ok(None);
        };
        let mut guard = state.lock();
        // 在锁内取时间，同一凭据的事件按时间有序
        let now = Instant::now();
        let (prev, generation) = guard.admit(&cfg, key, ident, replay, now)?;
        drop(guard);
        Ok(Some(Ticket {
            state,
            key,
            at: now,
            prev,
            generation,
            committed: false,
            done: false,
        }))
    }

    pub fn record_error(&self, credential_id: u64, class: ErrorClass) {
        if !self.is_enabled() {
            return;
        }
        if let Some(state) = self.state(credential_id) {
            state.lock().errors.add(class);
        }
    }

    /// 请求已经发往另一个凭据的上游，现在改由 `credential_id` 重发。
    pub fn record_replay(&self, credential_id: u64) {
        if !self.is_enabled() {
            return;
        }
        if let Some(state) = self.state(credential_id) {
            state.lock().replays_in += 1;
        }
    }

    /// 上游判定该凭据无权使用请求的模型。返回 true 时调用方应停止换凭据和重放，
    /// 直接把错误返回给客户端（gate）。observe 只计数，按旧逻辑继续。
    pub fn on_model_restricted(&self, credential_id: u64) -> bool {
        if !self.is_enabled() {
            return false;
        }
        let gate = self.config.read().mode == Mode::Gate;
        let Some(state) = self.state(credential_id) else {
            return false;
        };
        let mut s = state.lock();
        s.errors.add(ErrorClass::ModelRestricted);
        if gate {
            s.model_restricted_stops += 1;
        } else {
            s.model_restricted_would_stop += 1;
        }
        gate
    }

    /// 记录最终返回给客户端的错误类别。
    pub fn record_final_error(&self, error: &anyhow::Error) {
        if !self.is_enabled() {
            return;
        }
        if let Some(class) = ErrorClass::of(error) {
            self.final_errors.lock().add(class);
        }
    }

    /// `credentials` 为当前凭据 (id, 分组)；已删除凭据的状态在这里清掉。关闭时只返回配置。
    pub fn report(&self, credentials: &[(u64, Vec<String>)]) -> Report {
        let config = self.config();
        let mut report = Report {
            config,
            channel: aggregate(std::iter::empty(), &config),
            groups: Vec::new(),
            credentials: Vec::new(),
            final_errors: *self.final_errors.lock(),
        };
        if !self.is_enabled() {
            return report;
        }
        let live: std::collections::HashSet<u64> = credentials.iter().map(|(id, _)| *id).collect();
        let states = {
            let mut map = self.states.lock();
            map.retain(|id, _| live.contains(id));
            map.clone()
        };
        let now = Instant::now();
        let all: Vec<(CredentialStats, &Vec<String>)> = credentials
            .iter()
            .map(|(id, groups)| {
                // 凭据锁只在这条语句内持有（复制数据），聚合在下一条语句、锁外进行
                let snapshot = match states.get(id) {
                    Some(state) => state.lock().snapshot(now),
                    None => CredentialState::default().snapshot(now),
                };
                let stats = snapshot.stats(*id, &config, now);
                (stats, groups)
            })
            .collect();
        report.channel = aggregate(all.iter().map(|(s, _)| s), &config);
        let names: BTreeSet<&String> = all.iter().flat_map(|(_, g)| g.iter()).collect();
        report.groups = names
            .into_iter()
            .map(|name| GroupStats {
                group: name.clone(),
                stats: aggregate(
                    all.iter().filter(|(_, g)| g.contains(name)).map(|(s, _)| s),
                    &config,
                ),
            })
            .collect();
        report.credentials = all
            .into_iter()
            .map(|(mut s, _)| {
                s.users = top_users(std::mem::take(&mut s.users));
                s
            })
            .collect();
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLIENT: RequestIdentity = RequestIdentity {
        source: Source::Client,
        user: Some(7),
    };

    fn key(id: &str) -> Key {
        digest(id)
    }

    fn cfg(mode: Mode, limits: Limits) -> Config {
        Config {
            enabled: true,
            mode,
            scope: Scope::Credential,
            limits,
        }
    }

    fn ten_minutes(limit: u32) -> Limits {
        Limits {
            new10m: limit,
            ..Default::default()
        }
    }

    /// 准入后立即释放，返回该 ID 之前是否已知。
    fn hit(
        s: &mut CredentialState,
        c: &Config,
        id: &str,
        at: Instant,
    ) -> Result<bool, (&'static str, u64)> {
        let (prev, generation) = s.admit(c, key(id), CLIENT, false, at)?;
        s.release(key(id), generation);
        Ok(prev.is_some())
    }

    /// 当前记录的代次（ID 必须已知）。
    fn generation(s: &CredentialState, id: &str) -> u64 {
        s.known[&key(id)].generation
    }

    /// 模拟请求已发往上游后结束：commit 后释放，准入记录保留。
    fn sent(admitted: Result<Option<Ticket>, (&'static str, u64)>) {
        if let Some(mut ticket) = admitted.unwrap() {
            ticket.commit();
        }
    }

    fn window<'a>(stats: &'a CredentialStats, label: &str) -> &'a WindowStats {
        stats.windows.iter().find(|w| w.window == label).unwrap()
    }

    #[test]
    fn window_boundaries_count_a_new_id_for_exactly_the_window_length() {
        let c = cfg(Mode::Observe, Limits::default());
        let mut s = CredentialState::default();
        let t0 = Instant::now();
        let at = |secs| t0 + Duration::from_secs(secs);
        assert_eq!(hit(&mut s, &c, "a", t0), Ok(false));
        let before = s.stats(1, &c, at(599));
        assert_eq!(window(&before, "10m").observed_new, 1);
        assert_eq!(window(&before, "10m").active, 1);
        let after = s.stats(1, &c, at(600));
        assert_eq!(window(&after, "10m").observed_new, 0);
        assert_eq!(window(&after, "10m").active, 0);
        assert_eq!(window(&after, "30m").observed_new, 1);
        let day = s.stats(1, &c, at(86_399));
        assert_eq!((window(&day, "24h").observed_new, day.known24h), (1, 1));
        let gone = s.stats(1, &c, at(86_400));
        assert_eq!((window(&gone, "24h").observed_new, gone.known24h), (0, 0));
        // 24 小时没出现过的 ID 再来时重新算作新增
        assert_eq!(hit(&mut s, &c, "a", at(86_400)), Ok(false));
    }

    #[test]
    fn gate_rejects_only_new_ids_and_known_ids_pass_while_over_limit() {
        let c = cfg(Mode::Gate, ten_minutes(1));
        let mut s = CredentialState::default();
        let t0 = Instant::now();
        let at = |secs| t0 + Duration::from_secs(secs);
        assert_eq!(hit(&mut s, &c, "a", t0), Ok(false));
        assert_eq!(
            hit(&mut s, &c, "b", at(100)),
            Err(("conversation_new_10m", 500))
        );
        // 已有 ID 不受新增上限影响
        assert_eq!(hit(&mut s, &c, "a", at(200)), Ok(true));
        assert_eq!(hit(&mut s, &c, "a", at(599)), Ok(true));
        let stats = s.stats(1, &c, at(599));
        let w = window(&stats, "10m");
        assert_eq!(
            (
                w.observed_new,
                w.accepted_new,
                w.rejected_new,
                w.would_reject_new
            ),
            (2, 1, 1, 0)
        );
        // 被拒绝的 ID 不留会话历史
        assert_eq!((stats.known24h, w.active), (1, 1));
        assert_eq!(stats.errors.local_limit, 1);
        assert_eq!(stats.last_gate_reason, Some("conversation_new_10m"));
        assert_eq!(
            stats.gate_reasons,
            vec![GateReasonCount {
                reason: "conversation_new_10m",
                rejected: 1,
                would_reject: 0
            }]
        );
        // 第一个 ID 移出窗口的那一刻才有空位
        assert_eq!(hit(&mut s, &c, "b", at(600)), Ok(false));
        assert_eq!(
            hit(&mut s, &c, "c", at(601)),
            Err(("conversation_new_10m", 599))
        );
    }

    #[test]
    fn observe_never_rejects_and_counts_would_be_rejections() {
        let c = cfg(Mode::Observe, ten_minutes(1));
        let mut s = CredentialState::default();
        let t0 = Instant::now();
        for (i, id) in ["a", "b", "c"].into_iter().enumerate() {
            assert_eq!(
                hit(&mut s, &c, id, t0 + Duration::from_secs(i as u64)),
                Ok(false)
            );
        }
        let stats = s.stats(1, &c, t0 + Duration::from_secs(3));
        let w = window(&stats, "10m");
        assert_eq!(
            (
                w.observed_new,
                w.accepted_new,
                w.rejected_new,
                w.would_reject_new
            ),
            (3, 3, 0, 2)
        );
        assert_eq!((w.client_new, w.derived_new, w.limit), (3, 0, 1));
        assert_eq!(stats.known24h, 3);
        assert_eq!(stats.errors, ErrorCounts::default());
        assert_eq!(stats.gate_reasons[0].would_reject, 2);
    }

    #[test]
    fn simultaneous_windows_report_the_longest_wait() {
        let limits = Limits {
            new10m: 2,
            new1h: 2,
            ..Default::default()
        };
        let c = cfg(Mode::Gate, limits);
        let mut s = CredentialState::default();
        let t0 = Instant::now();
        let at = |secs| t0 + Duration::from_secs(secs);
        hit(&mut s, &c, "a", t0).unwrap();
        hit(&mut s, &c, "b", at(300)).unwrap();
        assert_eq!(
            hit(&mut s, &c, "c", at(400)),
            Err(("conversation_new_1h", 3_200))
        );
        // 10 分钟窗口已有空位，1 小时窗口仍然满
        assert_eq!(
            hit(&mut s, &c, "c", at(700)),
            Err(("conversation_new_1h", 2_900))
        );
        assert_eq!(hit(&mut s, &c, "c", at(3_600)), Ok(false));
        // 上限 0 表示不限
        let open = cfg(Mode::Gate, Limits::default());
        assert_eq!(hit(&mut s, &open, "d", at(3_601)), Ok(false));
    }

    #[test]
    fn rollback_leaves_no_trace_of_an_admission_that_was_not_sent() {
        let c = cfg(Mode::Observe, ten_minutes(1));
        let mut s = CredentialState::default();
        let t0 = Instant::now();
        let at = |secs| t0 + Duration::from_secs(secs);
        hit(&mut s, &c, "a", t0).unwrap();
        // 新 ID：撤销后既不已知，也不计入新增、RPM 和 would-reject
        let (prev, generation) = s.admit(&c, key("b"), CLIENT, false, at(5)).unwrap();
        s.rollback(key("b"), at(5), prev, generation);
        // 已知 ID：撤销后最近活跃时间恢复原值
        let (prev, generation) = s.admit(&c, key("a"), CLIENT, false, at(700)).unwrap();
        assert_eq!(prev, Some(t0));
        s.rollback(key("a"), at(700), prev, generation);
        let stats = s.stats(1, &c, at(700));
        assert_eq!(stats.known24h, 1);
        assert_eq!(window(&stats, "10m").active, 0);
        assert_eq!(window(&stats, "30m").observed_new, 1);
        assert_eq!(window(&stats, "30m").would_reject_new, 0);
        assert!(stats.gate_reasons.is_empty());
        assert_eq!(
            (
                stats.inflight_requests,
                stats.inflight_conversations,
                stats.rpm
            ),
            (0, 0, 0)
        );
        // 新增上限只按 "a" 计算
        assert_eq!(window(&stats, "30m").accepted_new, 1);
        assert_eq!(s.accepted.len(), 1);
    }

    #[test]
    fn inflight_conversations_are_reference_counted_and_rpm_uses_60_seconds() {
        let c = cfg(Mode::Observe, Limits::default());
        let mut s = CredentialState::default();
        let t0 = Instant::now();
        for id in ["a", "a", "b"] {
            s.admit(&c, key(id), CLIENT, false, t0).unwrap();
        }
        let (ga, gb) = (generation(&s, "a"), generation(&s, "b"));
        let stats = s.stats(1, &c, t0);
        assert_eq!(
            (stats.inflight_requests, stats.inflight_conversations),
            (3, 2)
        );
        s.release(key("a"), ga);
        s.release(key("b"), gb);
        let stats = s.stats(1, &c, t0 + Duration::from_secs(59));
        assert_eq!(
            (
                stats.inflight_requests,
                stats.inflight_conversations,
                stats.rpm
            ),
            (1, 1, 3)
        );
        assert_eq!(
            (
                stats.peak_inflight_requests,
                stats.peak_inflight_conversations
            ),
            (3, 2)
        );
        s.release(key("a"), ga);
        // 多余的释放不会让计数变成负数
        s.release(key("a"), ga);
        let stats = s.stats(1, &c, t0 + Duration::from_secs(60));
        assert_eq!(
            (
                stats.inflight_requests,
                stats.inflight_conversations,
                stats.rpm
            ),
            (0, 0, 0)
        );
    }

    #[test]
    fn capacity_evicts_the_least_recently_used_id() {
        let c = cfg(Mode::Observe, Limits::default());
        let mut s = CredentialState::default();
        let t0 = Instant::now();
        for i in 0..=CAPACITY {
            hit(
                &mut s,
                &c,
                &i.to_string(),
                t0 + Duration::from_millis(i as u64),
            )
            .unwrap();
        }
        let stats = s.stats(1, &c, t0 + Duration::from_secs(70));
        assert_eq!((stats.known24h, stats.evictions), (CAPACITY as u64, 1));
        assert!(!s.known.contains_key(&key("0")));
        assert!(s.known.contains_key(&key(&CAPACITY.to_string())));
    }

    #[test]
    fn disabled_control_is_a_no_op_and_keeps_no_state() {
        let control = ConversationControl::new(Config::default());
        assert!(!control.is_enabled());
        assert!(control.admit(1, "a", CLIENT, false).unwrap().is_none());
        control.record_error(1, ErrorClass::Upstream429);
        control.record_replay(1);
        assert!(!control.on_model_restricted(1));
        control.record_final_error(&crate::kiro::error::UpstreamRateLimitError::new(None).into());
        assert!(control.states.lock().is_empty());
        let report = control.report(&[(1, vec![])]);
        assert!(report.credentials.is_empty());
        assert_eq!(report.final_errors, ErrorCounts::default());
        // gate 与上限只有在总开关打开后才生效
        let gated_but_off = Config {
            enabled: false,
            ..cfg(Mode::Gate, ten_minutes(1))
        };
        control.set_config(gated_but_off);
        for id in ["a", "b", "c"] {
            assert!(control.admit(1, id, CLIENT, false).unwrap().is_none());
        }
        assert!(!control.on_model_restricted(1));
        assert!(control.states.lock().is_empty());
    }

    #[test]
    fn turning_off_drops_state_and_outstanding_tickets_release_safely() {
        let control = ConversationControl::new(cfg(Mode::Gate, ten_minutes(1)));
        let ticket = control.admit(1, "a", CLIENT, false).unwrap().unwrap();
        assert_eq!(
            control.admit(1, "b", CLIENT, false).unwrap_err().0,
            "conversation_new_10m"
        );
        assert!(control.on_model_restricted(1));
        control.record_final_error(&crate::kiro::error::UpstreamRateLimitError::new(None).into());
        control.set_config(Config::default());
        assert!(control.states.lock().is_empty());
        drop(ticket);
        control.set_config(cfg(Mode::Gate, ten_minutes(1)));
        let report = control.report(&[(1, vec![])]);
        assert_eq!(report.final_errors, ErrorCounts::default());
        assert_eq!(
            report.credentials[0],
            CredentialState::default().stats(1, &report.config, Instant::now())
        );
        // 关闭前的会话不再占用新增名额
        assert!(control.admit(1, "b", CLIENT, false).unwrap().is_some());
    }

    #[test]
    fn channel_and_groups_only_aggregate_per_credential_windows() {
        let control = ConversationControl::new(cfg(Mode::Gate, ten_minutes(1)));
        let derived = RequestIdentity {
            source: Source::Derived,
            user: Some(8),
        };
        sent(control.admit(1, "a", CLIENT, false));
        // 共享凭据：另一个用户的新 ID 同样计入凭据 1 的窗口并被拒绝
        assert!(control.admit(1, "b", derived, false).is_err());
        sent(control.admit(2, "b", derived, false));
        control.record_error(2, ErrorClass::Upstream429);
        // 凭据 1 受限不影响凭据 2
        assert!(control.on_model_restricted(1));
        assert!(control.admit(2, "b", CLIENT, false).unwrap().is_some());
        let report = control.report(&[
            (1, vec!["g1".into()]),
            (2, vec!["g1".into(), "g2".into()]),
            (3, vec![]),
        ]);
        let c = &report.channel;
        assert_eq!((c.credentials, c.known24h), (3, 2));
        let w = &c.windows[0];
        assert_eq!(
            (
                w.observed_new,
                w.accepted_new,
                w.rejected_new,
                w.client_new,
                w.derived_new
            ),
            (3, 2, 1, 1, 2)
        );
        assert_eq!(
            (
                c.errors.upstream429,
                c.errors.model_restricted,
                c.errors.local_limit
            ),
            (1, 1, 1)
        );
        assert_eq!(c.model_restricted_stops, 1);
        assert_eq!(c.gate_reasons[0].rejected, 1);
        assert_eq!(
            c.users,
            vec![
                UserStats {
                    key_id: Some(8),
                    observed_new24h: 2,
                    accepted_new24h: 1,
                    rejected_new24h: 1,
                    would_reject_new24h: 0
                },
                UserStats {
                    key_id: Some(7),
                    observed_new24h: 1,
                    accepted_new24h: 1,
                    ..Default::default()
                },
            ]
        );
        let group = |name: &str| report.groups.iter().find(|g| g.group == name).unwrap();
        assert_eq!(group("g1").stats.windows[0].observed_new, 3);
        assert_eq!(group("g2").stats.windows[0].observed_new, 1);
        assert_eq!(report.credentials.len(), 3);
        assert_eq!(report.credentials[1].inflight_requests, 0);
        // 已删除的凭据不再出现，它的状态也被清掉
        let report = control.report(&[(2, vec![])]);
        assert_eq!(report.credentials.len(), 1);
        assert_eq!(control.states.lock().len(), 1);
    }

    /// 准入后没发出去（客户端在排队时断开、profileArn 或端点解析失败等）就释放：退还新增名额。
    #[test]
    fn dropping_an_uncommitted_ticket_returns_the_new_conversation_slot() {
        let control = ConversationControl::new(cfg(Mode::Gate, ten_minutes(1)));
        drop(control.admit(1, "a", CLIENT, false).unwrap());
        // 发出去之后才占用名额
        let mut b = control.admit(1, "b", CLIENT, false).unwrap().unwrap();
        b.commit();
        drop(b);
        assert_eq!(
            control.admit(1, "c", CLIENT, false).unwrap_err().0,
            "conversation_new_10m"
        );
        let report = control.report(&[(1, vec![])]);
        let s = &report.credentials[0];
        let w = &s.windows[0];
        assert_eq!((w.observed_new, w.accepted_new, w.rejected_new), (2, 1, 1));
        assert_eq!((s.known24h, s.inflight_requests, s.rpm), (1, 0, 1));
    }

    /// 已经发往过其它凭据上游的请求换号重试：不当作新会话拦截，但计入本凭据的新增。
    #[test]
    fn replay_of_a_sent_request_is_not_gated_but_is_counted() {
        let control = ConversationControl::new(cfg(Mode::Gate, ten_minutes(1)));
        sent(control.admit(2, "other", CLIENT, false));
        assert!(control.admit(2, "a", CLIENT, false).is_err());
        sent(control.admit(2, "a", CLIENT, true));
        // 它占用了本凭据的新增名额，之后的新会话照常受限
        assert!(control.admit(2, "c", CLIENT, false).is_err());
        let report = control.report(&[(2, vec![])]);
        let w = &report.credentials[0].windows[0];
        assert_eq!((w.observed_new, w.accepted_new, w.rejected_new), (4, 2, 2));
        // 之后 "a" 是本凭据的已知会话
        assert!(control.admit(2, "a", CLIENT, false).unwrap().is_some());
    }

    /// ID 被遗忘后又被准入：旧请求结束时不扣新记录的在途计数。
    #[test]
    fn release_from_an_older_generation_does_not_touch_a_readmitted_id() {
        let c = cfg(Mode::Observe, Limits::default());
        let mut s = CredentialState::default();
        let t0 = Instant::now();
        let (_, old) = s.admit(&c, key("x"), CLIENT, false, t0).unwrap();
        // 24 小时后 "x" 过期被遗忘（旧请求仍在途），随后又被准入
        let later = t0 + Duration::from_secs(u64::from(DAY));
        let (_, new) = s.admit(&c, key("x"), CLIENT, false, later).unwrap();
        assert_ne!(old, new);
        assert_eq!((s.inflight_requests, s.inflight_conversations), (1, 1));
        s.release(key("x"), old);
        assert_eq!((s.inflight_requests, s.inflight_conversations), (1, 1));
        s.release(key("x"), new);
        assert_eq!((s.inflight_requests, s.inflight_conversations), (0, 0));
    }

    #[test]
    fn state_is_never_recreated_after_turning_off() {
        let control = ConversationControl::new(cfg(Mode::Observe, Limits::default()));
        sent(control.admit(1, "a", CLIENT, false));
        control.set_config(Config::default());
        assert!(control.state(1).is_none());
        control.record_error(1, ErrorClass::Upstream429);
        control.record_replay(1);
        assert!(!control.on_model_restricted(1));
        assert!(control.states.lock().is_empty());
    }

    #[test]
    fn limits_above_capacity_are_rejected_or_clamped() {
        let over = Limits {
            new24h: MAX_LIMIT + 1,
            ..Default::default()
        };
        assert!(cfg(Mode::Gate, over).validate().is_err());
        let max = Limits {
            new24h: MAX_LIMIT,
            ..Default::default()
        };
        assert!(cfg(Mode::Gate, max).validate().is_ok());
        // 启动时 config.json 里的超大上限按最大值执行
        let huge = Limits {
            new1h: u32::MAX,
            ..Default::default()
        };
        let control = ConversationControl::new(cfg(Mode::Gate, huge));
        assert_eq!(control.config().limits.new1h, MAX_LIMIT);
    }

    #[test]
    fn config_defaults_off_accepts_partial_patches_and_only_credential_scope() {
        let c: Config = serde_json::from_str("{}").unwrap();
        assert!(c.is_default() && !c.enabled && c.mode == Mode::Observe);
        assert_eq!(serde_json::to_value(c).unwrap()["scope"], "credential");
        let mut c: Config =
            serde_json::from_str(r#"{"enabled":true,"mode":"gate","limits":{"new1h":5}}"#).unwrap();
        c.apply(serde_json::from_str(r#"{"limits":{"new10m":2}}"#).unwrap());
        assert_eq!(
            (c.enabled, c.mode, c.limits.new1h, c.limits.new10m),
            (true, Mode::Gate, 5, 2)
        );
        c.apply(serde_json::from_str(r#"{"mode":"observe"}"#).unwrap());
        assert_eq!((c.mode, c.limits.new1h), (Mode::Observe, 5));
        assert!(serde_json::from_str::<Config>(r#"{"scope":"channel"}"#).is_err());
        assert!(serde_json::from_str::<Patch>(r#"{"scope":"channel"}"#).is_err());
        assert!(serde_json::from_str::<Patch>(r#"{"limits":{"new5m":1}}"#).is_err());
    }
}
