import { Input } from '@/components/ui/input'
import type { CredentialStatusItem, SessionLimits } from '@/types/api'

const modes = {
  off: '限制关闭',
  monitor: '仅模拟',
  enforce: '拦截',
}

export function sessionDraft(limits?: SessionLimits) {
  return {
    mode: limits?.mode ?? 'off',
    totalLimit: String(limits?.totalLimit ?? 0),
    activeLimit: String(limits?.activeLimit ?? 0),
    activeWindowSecs: String(limits?.activeWindowSecs ?? 3600),
    newLimit: String(limits?.newLimit ?? 0),
    newWindowSecs: String(limits?.newWindowSecs ?? 300),
    concurrentLimit: String(limits?.concurrentLimit ?? 0),
    queueTimeoutSecs: String(limits?.queueTimeoutSecs ?? 30),
  }
}

type Draft = ReturnType<typeof sessionDraft>

export function sessionSettings(draft: Draft): SessionLimits {
  return {
    mode: draft.mode,
    totalLimit: Number(draft.totalLimit),
    activeLimit: Number(draft.activeLimit),
    activeWindowSecs: Number(draft.activeWindowSecs),
    newLimit: Number(draft.newLimit),
    newWindowSecs: Number(draft.newWindowSecs),
    concurrentLimit: Number(draft.concurrentLimit),
    queueTimeoutSecs: Number(draft.queueTimeoutSecs),
  }
}

function windowLabel(seconds: number) {
  if (seconds % 3600 === 0) return `${seconds / 3600} 小时`
  if (seconds % 60 === 0) return `${seconds / 60} 分钟`
  return `${seconds} 秒`
}

function count(value: number, max: number) {
  return max ? `${value} / ${max}` : String(value)
}

export function SessionSummary({ credential, compact }: {
  credential: CredentialStatusItem
  compact?: boolean
}) {
  const { sessionLimits: limits, sessionStats: stats } = credential
  if (!stats || !limits) return null
  const enabled = limits.mode !== 'off'
  const summary = [
    ['24 小时去重', count(stats.total24h, enabled ? limits.totalLimit : 0)],
    [windowLabel(limits.activeWindowSecs) + '活跃', count(stats.active, enabled ? limits.activeLimit : 0)],
    [windowLabel(limits.newWindowSecs) + '新增', count(stats.newInWindow, enabled ? limits.newLimit : 0)],
    ['并发会话', count(stats.concurrent, enabled ? limits.concurrentLimit : 0)],
  ]
  if (compact) {
    return (
      <div className="mt-1 truncate text-xs tabular-nums text-muted-foreground"
        title={summary.map(([k, v]) => k + ' ' + v).join(' · ') + ' · ' + modes[limits.mode]}>
        24 小时会话 {stats.total24h} · 并发 {stats.concurrent} · 5 分钟新增 {stats.new5m}
        {enabled && ' · ' + modes[limits.mode]}
      </div>
    )
  }

  const details = [
    ['活跃会话（15 / 60 分钟）', stats.active15m + ' / ' + stats.active60m],
    ['新增会话（5 / 15 分钟）', stats.new5m + ' / ' + stats.new15m],
    ['当前并发（会话 / 请求）', stats.concurrent + ' / ' + stats.inFlightRequests],
    ['并发峰值（会话 / 请求）', stats.peakConcurrent + ' / ' + stats.peakRequests],
    ['累计模拟 / 实际拦截', stats.wouldBlock + ' / ' + stats.rejected],
    ['排队（累计 / 超时 / 当前）', [stats.queued, stats.queueTimeouts, stats.waiting].join(' / ')],
    ['命中（总量 / 活跃 / 新增 / 并发）',
      [stats.totalHits, stats.activeHits, stats.newHits, stats.concurrentHits].join(' / ')],
  ]
  return (
    <section aria-label="Claude 会话统计" className="rounded-xl border border-border/70 p-3 text-xs tabular-nums">
      <div className="flex items-center justify-between gap-2">
        <span className="text-[13px] font-medium">Claude 会话</span>
        <span className={limits.mode === 'enforce' ? 'font-medium text-amber-700 dark:text-amber-400' : 'text-muted-foreground'}>
          {modes[limits.mode]}
        </span>
      </div>
      <dl className="my-2 grid grid-cols-2 gap-2">
        {summary.map(([label, value]) => (
          <div key={label} className="rounded-lg bg-secondary/50 px-2.5 py-1.5">
            <dt className="text-muted-foreground">{label}</dt>
            <dd className="text-sm font-semibold">{value}</dd>
          </div>
        ))}
      </dl>
      <details>
        <summary className="cursor-pointer text-muted-foreground hover:text-foreground">
          窗口与峰值 · 模拟 {stats.wouldBlock} · 拦截 {stats.rejected}
        </summary>
        <dl className="mt-2 space-y-1">
          {details.map(([label, value]) => (
            <div key={label} className="flex justify-between gap-2">
              <dt className="text-muted-foreground">{label}</dt>
              <dd className="shrink-0">{value}</dd>
            </div>
          ))}
        </dl>
        <p className="mt-2 leading-5 text-muted-foreground">
          本实例按凭据统计已准入的会话。重启后重新累计，一次请求可命中多条规则。
        </p>
      </details>
      {stats.evictions > 0 && <p className="mt-2 text-amber-700 dark:text-amber-400">
        历史容量已满，累计淘汰 {stats.evictions} 个会话，去重和新增数据可能有偏差。
      </p>}
    </section>
  )
}

export function SessionLimitFields({ value, onChange, disabled }: {
  value: Draft
  onChange: (draft: Draft) => void
  disabled: boolean
}) {
  function field(name: Exclude<keyof Draft, 'mode'>, label: string) {
    const [min, max] = name === 'queueTimeoutSecs' ? [0, 600]
      : name.endsWith('Secs') ? [1, 86400] : [0, 65535]
    return (
      <label className="min-w-0 space-y-1 text-sm" htmlFor={name}>
        <span>{label}</span>
        <Input id={name} type="number" required min={min} max={max}
          step={1} value={value[name]} onChange={e => onChange({ ...value, [name]: e.target.value })} />
      </label>
    )
  }

  return (
    <fieldset disabled={disabled} className="space-y-3 rounded-lg border p-3">
      <legend className="px-1 text-sm font-medium">Claude 会话限制</legend>
      <div className="grid grid-cols-3 gap-1 rounded-lg bg-muted p-1" role="radiogroup" aria-label="会话限制模式">
        {(Object.keys(modes) as SessionLimits['mode'][]).map(mode => (
          <label key={mode} className="cursor-pointer">
            <input className="peer sr-only" type="radio" name="sessionMode" value={mode}
              checked={value.mode === mode} onChange={() => onChange({ ...value, mode })} />
            <span className="block rounded-md px-1 py-1.5 text-center text-xs text-muted-foreground peer-checked:bg-background peer-checked:font-medium peer-checked:text-foreground peer-checked:shadow-sm peer-focus-visible:ring-2 peer-focus-visible:ring-ring">
              {modes[mode]}
            </span>
          </label>
        ))}
      </div>
      <p className="text-xs leading-5 text-muted-foreground">
        {value.mode === 'off' && '只统计会话，保留下方设置。保存后不会因会话数量拦截请求。'}
        {value.mode === 'monitor' && '每次准入时累计超限次数，继续放行。模拟不会改变实际会话历史。'}
        {value.mode === 'enforce' && '新会话超限时改用本实例其他凭据，全部超限才返回本地 429 和 Retry-After。已在本凭据上的会话不会被挤走，并发满时排队等待。'}
      </p>
      <div className="grid grid-cols-2 gap-3">
        {field('totalLimit', '24 小时去重上限')}
        {field('concurrentLimit', '并发会话上限')}
        {field('activeLimit', '活跃会话上限')}
        {field('activeWindowSecs', '活跃窗口（秒）')}
        {field('newLimit', '新增会话上限')}
        {field('newWindowSecs', '新增窗口（秒）')}
        {field('queueTimeoutSecs', '排队超时（秒）')}
      </div>
      <p className="text-xs leading-5 text-muted-foreground">
        上限填 0 表示不限。窗口为 1 至 86400 秒，排队超时为 0 至 600 秒，0 表示不排队。
        上限只约束本凭据近 24 小时没出现过的会话。已有会话在并发满时排队，超时后改用其他凭据。
        同一 ID 的并发请求只占一个会话。统计随实例重启清零。
      </p>
    </fieldset>
  )
}
