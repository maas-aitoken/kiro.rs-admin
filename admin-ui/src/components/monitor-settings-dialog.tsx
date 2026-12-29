import { useEffect, useState, type ReactNode } from 'react'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { BellRing, Plus, Send, Trash2 } from 'lucide-react'
import { toast } from 'sonner'
import { Button } from '@/components/ui/button'
import { Checkbox } from '@/components/ui/checkbox'
import { Input } from '@/components/ui/input'
import { Switch } from '@/components/ui/switch'
import {
  Dialog, DialogContent, DialogHeader, DialogTitle, DialogDescription, DialogFooter,
} from '@/components/ui/dialog'
import {
  Select, SelectTrigger, SelectValue, SelectContent, SelectItem,
} from '@/components/ui/select'
import {
  getMonitorConfig, setMonitorConfig, testMonitorNotification,
  type MonitorAlertType, type MonitorConfig, type MonitorTestResult, type NotifyChannelKind,
  type QuietPeriod, type SetMonitorConfig,
} from '@/api/settings'
import { extractErrorMessage } from '@/lib/utils'

interface MonitorSettingsDialogProps {
  open: boolean
  onOpenChange: (open: boolean) => void
}

const KIND_LABEL: Record<NotifyChannelKind, string> = {
  wecom: '企业微信',
  feishu: '飞书',
  dingtalk: '钉钉',
}

const KIND_URL_HINT: Record<NotifyChannelKind, string> = {
  wecom: 'https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=…',
  feishu: 'https://open.feishu.cn/open-apis/bot/v2/hook/…',
  dingtalk: 'https://oapi.dingtalk.com/robot/send?access_token=…',
}

const ALERT_OPTIONS = [
  { type: 'usage', label: '用量（容量）', enabledKey: 'usageAlertEnabled' },
  { type: 'noClaude', label: '无 Claude 模型', enabledKey: 'noClaudeAlertEnabled' },
  { type: 'idle', label: '无请求', enabledKey: 'idleAlertEnabled' },
] as const
const ALL_ALERT_TYPES = ALERT_OPTIONS.map(({ type }) => type)

const MAX_CHANNELS = 10
const MAX_QUIET_PERIODS = 10
const MAX_IDLE_THRESHOLDS = 10
const MAX_IDLE_MINUTES = 7 * 24 * 60

/** 渠道的编辑态。已保存渠道的 webhook / 密钥不回显，输入框留空表示不修改。 */
interface ChannelDraft {
  /** 列表 key，新增渠道用临时值 */
  key: string
  /** 已保存渠道的 ID */
  id?: string
  kind: NotifyChannelKind
  name: string
  webhookUrl: string
  webhookUrlMasked?: string
  secret: string
  secretSet: boolean
  clearSecret: boolean
  enabled: boolean
  alertTypes: MonitorAlertType[]
}

interface Draft {
  enabled: boolean
  channels: ChannelDraft[]
  usageAlertEnabled: boolean
  usageThresholdsPercent: string
  noClaudeAlertEnabled: boolean
  idleAlertEnabled: boolean
  idleThresholds: string
  quietPeriods: QuietPeriod[]
}

function toDraft(cfg: MonitorConfig): Draft {
  return {
    enabled: cfg.enabled,
    channels: cfg.channels.map((c) => ({
      key: c.id,
      id: c.id,
      kind: c.kind,
      name: c.name,
      webhookUrl: '',
      webhookUrlMasked: c.webhookUrlMasked,
      secret: '',
      secretSet: c.secretSet,
      clearSecret: false,
      enabled: c.enabled,
      alertTypes: c.alertTypes ?? ALL_ALERT_TYPES,
    })),
    usageAlertEnabled: cfg.usageAlertEnabled,
    usageThresholdsPercent: cfg.usageThresholdsPercent.join(', '),
    noClaudeAlertEnabled: cfg.noClaudeAlertEnabled,
    idleAlertEnabled: cfg.idleAlertEnabled,
    idleThresholds: cfg.idleThresholdsMinutes.join(', '),
    quietPeriods: cfg.quietPeriods.map((p) => ({ ...p })),
  }
}

/** 校验并转换为请求体；不合法时抛出可直接展示的错误 */
function toRequest(draft: Draft): SetMonitorConfig {
  const usageThresholdsPercent = [...new Set(draft.usageThresholdsPercent.split(/[,，\s]+/).filter(Boolean).map(Number))]
  if (!usageThresholdsPercent.length || usageThresholdsPercent.length > 3) {
    throw new Error('用量阈值需要设置 1 至 3 档')
  }
  if (usageThresholdsPercent.some(v => !Number.isFinite(v) || v < 1 || v > 100)) {
    throw new Error('用量阈值必须在 1 到 100 之间')
  }

  const idleThresholdsMinutes = draft.idleThresholds
    .split(/[,，\s]+/)
    .filter((s) => s !== '')
    .map((s) => {
      const n = Number(s)
      if (!Number.isInteger(n) || n < 1 || n > MAX_IDLE_MINUTES) {
        throw new Error(`无请求阈值必须是 1 到 ${MAX_IDLE_MINUTES} 之间的整数分钟: ${s}`)
      }
      return n
    })
  if (draft.idleAlertEnabled && idleThresholdsMinutes.length === 0) {
    throw new Error('开启无请求告警时至少需要一个阈值')
  }
  if (new Set(idleThresholdsMinutes).size > MAX_IDLE_THRESHOLDS) {
    throw new Error(`无请求阈值最多 ${MAX_IDLE_THRESHOLDS} 档`)
  }

  for (const p of draft.quietPeriods) {
    if (!p.start || !p.end) throw new Error('免打扰时段的起止时间不能为空')
    if (p.start === p.end) throw new Error('免打扰时段的起止时间不能相同')
  }

  const channels = draft.channels.map((c) => {
    if (!c.alertTypes.length) {
      throw new Error(`${c.name.trim() || KIND_LABEL[c.kind]} 渠道至少要选择一种告警`)
    }
    const webhookUrl = c.webhookUrl.trim()
    if (!c.id && !webhookUrl) {
      throw new Error(`${KIND_LABEL[c.kind]}渠道缺少 webhook 地址`)
    }
    if (webhookUrl && !webhookUrl.startsWith('https://')) {
      throw new Error(`${KIND_LABEL[c.kind]}渠道的 webhook 地址必须以 https:// 开头`)
    }
    const secret = c.secret.trim()
    return {
      id: c.id,
      kind: c.kind,
      name: c.name.trim(),
      webhookUrl: webhookUrl || undefined,
      secret: c.clearSecret ? '' : secret || undefined,
      enabled: c.enabled,
      alertTypes: c.alertTypes,
    }
  })

  return {
    enabled: draft.enabled,
    channels,
    usageAlertEnabled: draft.usageAlertEnabled,
    usageThresholdsPercent,
    noClaudeAlertEnabled: draft.noClaudeAlertEnabled,
    idleAlertEnabled: draft.idleAlertEnabled,
    idleThresholdsMinutes,
    quietPeriods: draft.quietPeriods,
  }
}

function reportTestResults(results: MonitorTestResult[]) {
  const failed = results.filter((r) => !r.ok)
  if (failed.length === 0) {
    toast.success(`测试通知已发送到 ${results.length} 个渠道`)
    return
  }
  for (const r of failed) {
    toast.error(`${KIND_LABEL[r.kind]}${r.name ? ` ${r.name}` : ''} 发送失败: ${r.error ?? '未知错误'}`)
  }
  if (failed.length < results.length) {
    toast.success(`其余 ${results.length - failed.length} 个渠道发送成功`)
  }
}

/**
 * 监控通知设置：群机器人渠道、用量告警、无请求告警、免打扰时段。
 * 整份配置一次保存，后端热生效并写回 config.json。
 */
export function MonitorSettingsDialog({ open, onOpenChange }: MonitorSettingsDialogProps) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-2xl max-h-[85vh] flex flex-col">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            <BellRing className="h-4 w-4" />监控通知
          </DialogTitle>
          <DialogDescription>
            通过群机器人通知账号用量、Claude 模型可用情况和成功请求中断。保存后立即生效。
          </DialogDescription>
        </DialogHeader>
        {open && <MonitorSettingsForm />}
      </DialogContent>
    </Dialog>
  )
}

function Section({ title, desc, children }: { title: string; desc?: string; children: ReactNode }) {
  return (
    <section className="rounded-lg border p-3 space-y-3">
      <div>
        <h3 className="text-sm font-medium">{title}</h3>
        {desc && <p className="text-[11px] text-muted-foreground mt-0.5">{desc}</p>}
      </div>
      {children}
    </section>
  )
}

function ToggleRow({
  label, hint, checked, disabled, onChange,
}: {
  label: string
  hint?: string
  checked: boolean
  disabled?: boolean
  onChange: (v: boolean) => void
}) {
  return (
    <label className="flex items-center justify-between gap-3">
      <span className="text-[13px]">
        {label}
        {hint && <span className="block text-[11px] text-muted-foreground">{hint}</span>}
      </span>
      <Switch checked={checked} disabled={disabled} onCheckedChange={onChange} />
    </label>
  )
}

function MonitorSettingsForm() {
  const qc = useQueryClient()
  const { data, isLoading, error } = useQuery({
    queryKey: ['monitorConfig'],
    queryFn: getMonitorConfig,
    // 重新取数会覆盖未保存的编辑
    refetchOnWindowFocus: false,
  })
  const [draft, setDraft] = useState<Draft | null>(null)

  useEffect(() => {
    if (data) setDraft(toDraft(data))
  }, [data])

  const save = useMutation({
    mutationFn: setMonitorConfig,
    onSuccess: (saved) => {
      qc.setQueryData(['monitorConfig'], saved)
      toast.success('监控通知配置已保存')
    },
    onError: (err) => toast.error(`保存失败: ${extractErrorMessage(err)}`),
  })

  const test = useMutation({
    mutationFn: (channelId?: string) => testMonitorNotification(channelId),
    onSuccess: reportTestResults,
    onError: (err) => toast.error(`测试失败: ${extractErrorMessage(err)}`),
  })

  if (error) {
    return <p className="text-[13px] text-destructive">加载失败: {extractErrorMessage(error)}</p>
  }
  if (isLoading || !draft || !data) {
    return <p className="text-[13px] text-muted-foreground">加载中…</p>
  }

  const patch = (p: Partial<Draft>) => setDraft({ ...draft, ...p })
  const patchChannel = (key: string, p: Partial<ChannelDraft>) =>
    patch({ channels: draft.channels.map((c) => (c.key === key ? { ...c, ...p } : c)) })
  const patchQuiet = (index: number, p: Partial<QuietPeriod>) =>
    patch({ quietPeriods: draft.quietPeriods.map((q, i) => (i === index ? { ...q, ...p } : q)) })

  const handleSave = () => {
    let body: SetMonitorConfig
    try {
      body = toRequest(draft)
    } catch (err) {
      toast.error(err instanceof Error ? err.message : String(err))
      return
    }
    save.mutate(body)
  }

  const hasSavedEnabledChannel = data.channels.some((c) => c.enabled)
  const unassignedAlerts = ALERT_OPTIONS.filter(({ type, enabledKey }) =>
    draft[enabledKey] && !draft.channels.some((c) => c.enabled && c.alertTypes.includes(type))
  )

  return (
    <>
      <div className="space-y-4 overflow-y-auto pr-1">
        <Section title="总开关">
          <ToggleRow
            label="启用监控通知"
            hint="关闭后不发送任何告警，测试通知不受影响"
            checked={draft.enabled}
            onChange={(v) => patch({ enabled: v })}
          />
          {draft.enabled && unassignedAlerts.length > 0 && (
            <p className="text-[11px] text-amber-600 dark:text-amber-500">
              没有已启用的渠道接收{unassignedAlerts.map(({ label }) => label).join('、')}告警。
            </p>
          )}
        </Section>

        <Section
          title="通知渠道"
          desc="每个渠道只接收勾选的告警及其恢复通知。要单独发送用量告警，请在新飞书渠道只勾选「用量（容量）」，并在原渠道取消勾选该项。"
        >
          {draft.channels.length === 0 && (
            <p className="text-[12px] text-muted-foreground">尚未添加渠道。</p>
          )}
          {draft.channels.map((c) => (
            <ChannelEditor
              key={c.key}
              channel={c}
              testing={test.isPending}
              onChange={(p) => patchChannel(c.key, p)}
              onRemove={() => patch({ channels: draft.channels.filter((x) => x.key !== c.key) })}
              onTest={() => test.mutate(c.id)}
            />
          ))}
          <div className="flex items-center justify-between gap-2">
            <Button
              size="sm"
              variant="outline"
              disabled={draft.channels.length >= MAX_CHANNELS}
              onClick={() =>
                patch({
                  channels: [
                    ...draft.channels,
                    {
                      key: `new-${Date.now()}`,
                      kind: 'wecom',
                      name: '',
                      webhookUrl: '',
                      secret: '',
                      secretSet: false,
                      clearSecret: false,
                      enabled: true,
                      alertTypes: ALL_ALERT_TYPES,
                    },
                  ],
                })
              }
            >
              <Plus className="h-3.5 w-3.5" />添加渠道
            </Button>
            <Button
              size="sm"
              variant="outline"
              disabled={!hasSavedEnabledChannel || test.isPending}
              title={hasSavedEnabledChannel ? '向所有已保存且启用的渠道发送测试消息' : '请先保存至少一个启用的渠道'}
              onClick={() => test.mutate(undefined)}
            >
              <Send className="h-3.5 w-3.5" />{test.isPending ? '发送中…' : '测试全部'}
            </Button>
          </div>
          <p className="text-[11px] text-muted-foreground">
            测试使用已保存的配置，修改后请先保存再测试。
          </p>
        </Section>

        <Section
          title="用量告警"
          desc="每个账号逐档通知，一次跨多档只通知最高档。用量回落到已告警档位以下时通知恢复。"
        >
          <ToggleRow
            label="启用用量告警"
            checked={draft.usageAlertEnabled}
            onChange={(v) => patch({ usageAlertEnabled: v })}
          />
          <label className="space-y-1 block">
            <span className="text-[12px] text-muted-foreground">用量阈值（%，最多 3 档，用逗号分隔）</span>
            <Input
              value={draft.usageThresholdsPercent}
              onChange={(e) => patch({ usageThresholdsPercent: e.target.value })}
              placeholder="80, 90, 100"
              className="h-8 text-[13px]"
            />
          </label>
          {!data.balanceRefreshEnabled && (
            <p className="text-[11px] text-amber-600 dark:text-amber-500">
              余额后台刷新已关闭（balanceRefreshIntervalSecs = 0），用量告警没有数据来源，不会触发。
            </p>
          )}
        </Section>

        <Section
          title="无 Claude 模型告警"
          desc="账号移入 no_claude 分组时，通知剩余可用账号数，并在有数据时显示已用量、总额度和使用比例。可用账号数不含已禁用和 no_claude 分组的账号，降至 0 时告警一次。"
        >
          <ToggleRow
            label="启用无 Claude 模型告警"
            checked={draft.noClaudeAlertEnabled}
            onChange={(v) => patch({ noClaudeAlertEnabled: v })}
          />
        </Section>

        <Section
          title="无请求告警"
          desc="按连续没有成功请求的时长分档通知。期间有报错会注明，成功请求恢复后再通知一次。"
        >
          <ToggleRow
            label="启用无请求告警"
            checked={draft.idleAlertEnabled}
            onChange={(v) => patch({ idleAlertEnabled: v })}
          />
          <label className="space-y-1 block">
            <span className="text-[12px] text-muted-foreground">阈值（分钟，多档用逗号分隔）</span>
            <Input
              value={draft.idleThresholds}
              onChange={(e) => patch({ idleThresholds: e.target.value })}
              placeholder="10, 30"
              className="h-8 text-[13px]"
            />
          </label>
        </Section>

        <Section
          title="免打扰时段"
          desc={`时段内不发送任何告警，按服务器本地时间判断（当前 ${data.serverTime}${data.inQuietPeriod ? '，处于免打扰时段' : ''}）。结束时间早于开始时间表示跨零点。`}
        >
          {draft.quietPeriods.length === 0 && (
            <p className="text-[12px] text-muted-foreground">未设置免打扰时段，全天发送通知。</p>
          )}
          {draft.quietPeriods.map((q, i) => (
            <div key={i} className="flex items-center gap-2">
              <Input
                type="time"
                aria-label="开始时间"
                value={q.start}
                onChange={(e) => patchQuiet(i, { start: e.target.value })}
                className="h-8 text-[13px] w-32"
              />
              <span className="text-[12px] text-muted-foreground">至</span>
              <Input
                type="time"
                aria-label="结束时间"
                value={q.end}
                onChange={(e) => patchQuiet(i, { end: e.target.value })}
                className="h-8 text-[13px] w-32"
              />
              <Button
                size="icon"
                variant="ghost"
                className="h-8 w-8"
                title="删除时段"
                onClick={() => patch({ quietPeriods: draft.quietPeriods.filter((_, x) => x !== i) })}
              >
                <Trash2 className="h-3.5 w-3.5" />
              </Button>
            </div>
          ))}
          <Button
            size="sm"
            variant="outline"
            disabled={draft.quietPeriods.length >= MAX_QUIET_PERIODS}
            onClick={() => patch({ quietPeriods: [...draft.quietPeriods, { start: '23:00', end: '08:00' }] })}
          >
            <Plus className="h-3.5 w-3.5" />添加时段
          </Button>
        </Section>
      </div>
      <DialogFooter>
        <Button onClick={handleSave} disabled={save.isPending}>
          {save.isPending ? '保存中…' : '保存'}
        </Button>
      </DialogFooter>
    </>
  )
}

function ChannelEditor({
  channel, testing, onChange, onRemove, onTest,
}: {
  channel: ChannelDraft
  testing: boolean
  onChange: (p: Partial<ChannelDraft>) => void
  onRemove: () => void
  onTest: () => void
}) {
  const saved = Boolean(channel.id)
  const supportsSecret = channel.kind !== 'wecom'
  return (
    <div className="rounded-md border p-2.5 space-y-2">
      <div className="flex items-center gap-2">
        <Select value={channel.kind} onValueChange={(v) => onChange({ kind: v as NotifyChannelKind })}>
          <SelectTrigger className="h-8 w-28 text-[13px]" aria-label="机器人类型">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {(Object.keys(KIND_LABEL) as NotifyChannelKind[]).map((k) => (
              <SelectItem key={k} value={k}>{KIND_LABEL[k]}</SelectItem>
            ))}
          </SelectContent>
        </Select>
        <Input
          value={channel.name}
          onChange={(e) => onChange({ name: e.target.value })}
          placeholder="备注名（可选）"
          aria-label="备注名"
          className="h-8 text-[13px] flex-1"
        />
        <Switch
          checked={channel.enabled}
          onCheckedChange={(v) => onChange({ enabled: v })}
          aria-label="启用渠道"
        />
        <Button
          size="icon"
          variant="ghost"
          className="h-8 w-8"
          disabled={!saved || testing}
          title={saved ? '发送测试消息' : '保存后可测试'}
          onClick={onTest}
        >
          <Send className="h-3.5 w-3.5" />
        </Button>
        <Button size="icon" variant="ghost" className="h-8 w-8" title="删除渠道" onClick={onRemove}>
          <Trash2 className="h-3.5 w-3.5" />
        </Button>
      </div>
      <Input
        value={channel.webhookUrl}
        onChange={(e) => onChange({ webhookUrl: e.target.value })}
        placeholder={saved ? `${channel.webhookUrlMasked}（留空不修改）` : KIND_URL_HINT[channel.kind]}
        aria-label="webhook 地址"
        autoComplete="off"
        className="h-8 text-[13px] font-mono"
      />
      {supportsSecret && (
        <div className="flex items-center gap-2">
          <Input
            type="password"
            value={channel.secret}
            disabled={channel.clearSecret}
            onChange={(e) => onChange({ secret: e.target.value })}
            placeholder={
              channel.clearSecret
                ? '保存后清除密钥'
                : channel.secretSet
                  ? '加签密钥已设置（留空不修改）'
                  : '加签密钥（可选，机器人开启签名校验时填写）'
            }
            aria-label="加签密钥"
            autoComplete="new-password"
            className="h-8 text-[13px] font-mono flex-1"
          />
          {channel.secretSet && (
            <Button
              size="sm"
              variant="ghost"
              onClick={() => onChange({ clearSecret: !channel.clearSecret, secret: '' })}
            >
              {channel.clearSecret ? '撤销' : '清除密钥'}
            </Button>
          )}
        </div>
      )}
      <div className="flex flex-wrap items-center gap-x-4 gap-y-2 text-[12px]" role="group" aria-label="接收告警">
        <span className="text-muted-foreground">接收告警</span>
        {ALERT_OPTIONS.map(({ type, label }) => (
          <label key={type} className="flex cursor-pointer items-center gap-1.5">
            <Checkbox
              checked={channel.alertTypes.includes(type)}
              onCheckedChange={(checked) => onChange({
                alertTypes: checked
                  ? [...channel.alertTypes, type]
                  : channel.alertTypes.filter((t) => t !== type),
              })}
            />
            {label}
          </label>
        ))}
      </div>
      {!channel.alertTypes.length && (
        <p className="text-[11px] text-destructive">请至少选择一种告警。</p>
      )}
    </div>
  )
}
