import axios from 'axios'
import { storage } from '@/lib/storage'

const api = axios.create({
  baseURL: '/api/admin',
  timeout: 15000,
  headers: { 'Content-Type': 'application/json' },
})

api.interceptors.request.use((config) => {
  const apiKey = storage.getApiKey()
  if (apiKey) {
    config.headers['x-api-key'] = apiKey
  }
  return config
})

export interface SelfHealConfig {
  suspendedDetectionEnabled: boolean
  suspendedBanKeywords: string[]
  enabled: boolean
  minIntervalSecs: number
  maxConsecutiveRounds: number
  /** 只读：所有凭据当前最大连续自愈轮数 */
  consecutiveRounds: number
  /** 只读：累计自愈次数 */
  totalCount: number
}

export type SelfHealPatch = Partial<
  Pick<SelfHealConfig,
    'suspendedDetectionEnabled' | 'suspendedBanKeywords' | 'enabled' | 'minIntervalSecs' | 'maxConsecutiveRounds'>
>

export interface ModelApiRetryConfig {
  enabled: boolean
}

export interface UpstreamTimeoutsConfig {
  connectTimeoutSecs: number
  readTimeoutSecs: number
  streamIdleTimeoutSecs: number
  /** 0 = 不限 */
  totalTimeoutSecs: number
}

export interface SessionAffinityConfig {
  enabled: boolean
  ttlSecs: number
  hits: number
  misses: number
  activeBindings: number
}

export interface AccountThrottleFullConfig {
  failover: boolean
  cooldownSecs: number
  rateLimitCooldownSecs: number
  minHits: number
  retryDelayMs: number
  hitWindowSecs: number
  // 账号级 429 保护：开关默认全部 false，false 时行为与引入前一致
  /** 账号级 429 不走端点降级链，直接冷却换号 */
  skipEndpointFallback: boolean
  /** 成功不清账号级限流状态（备用端点成功、在途请求成功、命中计数） */
  keepThrottleStateOnSuccess: boolean
  /** 速率类冷却逐级加长（与熔断任一打开时 Retry-After 取最早恢复时间） */
  rateLimitEscalationEnabled: boolean
  /** 逐级窗口（秒） */
  rateLimitEscalationWindowSecs: number
  /** 逐级冷却上限（秒） */
  rateLimitCooldownMaxSecs: number
  /** 10 分钟速率类 429 熔断 */
  rateLimitBreakerEnabled: boolean
  /** 熔断阈值 */
  rateLimitBreakerHits: number
  /** 新凭据预热 */
  warmupEnabled: boolean
  /** 预热时长（小时） */
  warmupHours: number
  /** 预热期 RPM 上限 */
  warmupRpm: number
  /** 上游 IMAGE_COUNT_EXCEEDED 直接返回 400 */
  rejectImageCountExceeded: boolean
}

export interface CacheMeteringStats {
  hits: number
  misses: number
  missNoEntry: number
  missExpired: number
  missEvicted: number
  missNoBreakpoint: number
  evictedTotal: number
  expiredTotal: number
  tombstoneClears: number
}

export interface CacheMeteringConfig {
  enabled: boolean
  capacity: number
  entries: number
  persistEnabled: boolean
  missDiagnostics: boolean
  stats: CacheMeteringStats
}

export interface CustomHeaderRule {
  key: string
  value: string
  enabled: boolean
}

async function getJson<T>(path: string): Promise<T> {
  const { data } = await api.get<T>(path)
  return data
}

async function putJson<T>(path: string, body: unknown): Promise<T> {
  const { data } = await api.put<T>(path, body)
  return data
}

export const getSelfHealConfig = () => getJson<SelfHealConfig>('/config/self-heal')
export const setSelfHealConfig = (patch: SelfHealPatch) =>
  putJson<SelfHealConfig>('/config/self-heal', patch)

export const getModelApiRetryConfig = () => getJson<ModelApiRetryConfig>('/config/model-api-retry')
export const setModelApiRetryConfig = (body: ModelApiRetryConfig) =>
  putJson<ModelApiRetryConfig>('/config/model-api-retry', body)

export const getUpstreamTimeoutsConfig = () =>
  getJson<UpstreamTimeoutsConfig>('/config/upstream-timeouts')
export const setUpstreamTimeoutsConfig = (patch: Partial<UpstreamTimeoutsConfig>) =>
  putJson<UpstreamTimeoutsConfig>('/config/upstream-timeouts', patch)

export const getSessionAffinityConfig = () =>
  getJson<SessionAffinityConfig>('/config/session-affinity')
export const setSessionAffinityConfig = (patch: Partial<Pick<SessionAffinityConfig, 'enabled' | 'ttlSecs'>>) =>
  putJson<SessionAffinityConfig>('/config/session-affinity', patch)

export const getAccountThrottleFullConfig = () =>
  getJson<AccountThrottleFullConfig>('/config/account-throttle')
export const setAccountThrottleFullConfig = (patch: Partial<AccountThrottleFullConfig>) =>
  putJson<AccountThrottleFullConfig>('/config/account-throttle', patch)

export const getCacheMeteringConfig = () => getJson<CacheMeteringConfig>('/config/cache-metering')
export const setCacheMeteringConfig = (body: { enabled: boolean }) =>
  putJson<CacheMeteringConfig>('/config/cache-metering', body)

export const getCustomHeaders = () =>
  getJson<{ headers: CustomHeaderRule[] }>('/config/custom-headers')
export const setCustomHeaders = (headers: CustomHeaderRule[]) =>
  putJson<{ headers: CustomHeaderRule[] }>('/config/custom-headers', { headers })

// ============ 监控通知 ============

export type NotifyChannelKind = 'wecom' | 'feishu' | 'dingtalk'
export type MonitorAlertType = 'usage' | 'noClaude' | 'idle'

export interface MonitorChannel {
  id: string
  kind: NotifyChannelKind
  name: string
  /** 脱敏后的 webhook 地址，仅用于展示 */
  webhookUrlMasked: string
  secretSet: boolean
  enabled: boolean
  /** 旧版配置未指定时接收全部告警 */
  alertTypes?: MonitorAlertType[]
}

export interface QuietPeriod {
  /** HH:MM，服务器本地时区 */
  start: string
  end: string
}

export interface MonitorConfig {
  enabled: boolean
  channels: MonitorChannel[]
  usageAlertEnabled: boolean
  usageThresholdsPercent: number[]
  noClaudeAlertEnabled: boolean
  idleAlertEnabled: boolean
  idleThresholdsMinutes: number[]
  quietPeriods: QuietPeriod[]
  /** 只读：服务器本地时间 HH:MM */
  serverTime: string
  /** 只读：当前是否处于免打扰时段 */
  inQuietPeriod: boolean
  /** 只读：余额后台刷新是否开启（关闭时用量告警没有数据来源） */
  balanceRefreshEnabled: boolean
}

export interface SetMonitorChannel {
  /** 已保存渠道的 ID；新增渠道不传 */
  id?: string
  kind: NotifyChannelKind
  name: string
  /** 已保存渠道不传表示沿用原地址 */
  webhookUrl?: string
  /** 不传 = 沿用原密钥；空串 = 清除 */
  secret?: string
  enabled: boolean
  alertTypes: MonitorAlertType[]
}

export interface SetMonitorConfig {
  enabled: boolean
  channels: SetMonitorChannel[]
  usageAlertEnabled: boolean
  usageThresholdsPercent: number[]
  noClaudeAlertEnabled: boolean
  idleAlertEnabled: boolean
  idleThresholdsMinutes: number[]
  quietPeriods: QuietPeriod[]
}

export interface MonitorTestResult {
  id: string
  kind: NotifyChannelKind
  name: string
  ok: boolean
  error?: string
}

export const getMonitorConfig = () => getJson<MonitorConfig>('/config/monitor')
export const setMonitorConfig = (body: SetMonitorConfig) =>
  putJson<MonitorConfig>('/config/monitor', body)
export async function testMonitorNotification(channelId?: string): Promise<MonitorTestResult[]> {
  const { data } = await api.post<{ results: MonitorTestResult[] }>(
    '/config/monitor/test',
    channelId ? { channelId } : {},
    // 每个渠道最多重试一次，留足时间
    { timeout: 40000 },
  )
  return data.results
}
