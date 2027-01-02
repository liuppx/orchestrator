import { useState } from 'react'
import { ChevronDown, ChevronRight, TriangleAlert } from 'lucide-react'
import { Button } from '../../components/ui/button'
import { Input } from '../../components/ui/input'
import { Select } from '../../components/ui/select'
import { useAlertAction, useAlerts } from '../../platform/agents/alerts'
import type { Incident } from '../../platform/agents/alerts'
import { profileTerms } from '../../platform/agents/machines'
import type { Machine, MachineAlert } from '../../platform/agents/machines'
import { reasonText } from './machine-labels'
import type { DirectoryTarget } from './service-directory'

const targetActions = { system_task: '查看计划', machine: '查看机器', service: '查看服务', task: '查看任务', discovery: '查看原因' }
const delivery = { pending: '等待投递', sent: '已送达', failed: '投递失败', cancelled: '已取消' }
const events = { opened: '首次通知', reminder: '重复提醒', resolved: '恢复通知' }
const date = new Intl.DateTimeFormat('zh-CN', {
  month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit', second: '2-digit', hour12: false,
})
function time(value?: string | null) {
  const stamp = Date.parse(value ?? '')
  return Number.isFinite(stamp) ? date.format(stamp) : '—'
}

function state(item?: Incident) {
  if (!item) return '等待记录'
  if (item.monitoring_ended) return '停止监控'
  if (item.resolved_at) return '已恢复'
  if (item.unverified) return '待核实'
  if (item.silenced) return '已静默'
  return item.acknowledged_at ? '已确认' : '待处理'
}

function IncidentActions({ wallet, item, operator }: { wallet: string | null; item: Incident; operator: boolean }) {
  const action = useAlertAction(wallet)
  const [hours, setHours] = useState(1)
  const disabled = action.isPending
  return <div className="incident-info">
    <div className="incident-facts">
      <span>首次发现 <strong>{time(item.opened_at)}</strong></span>
      <span>最近发现 <strong>{time(item.last_seen_at)}</strong></span>
      <span>异常采样 <strong>{item.occurrences} 次</strong></span>
      {item.acknowledged_at && <span>已确认 <strong>{time(item.acknowledged_at)}</strong></span>}
      {item.resolved_at ? <span>{item.monitoring_ended ? '已停止监控' : '已恢复'} <strong>{time(item.resolved_at)}</strong></span>
        : item.silenced && <span>静默至 <strong>{time(item.silenced_until)}</strong></span>}
      {item.delivery_status && item.delivery_event && <span className={item.delivery_status === 'failed' ? 'machine-failure' : ''}>
        {events[item.delivery_event]} <strong>{delivery[item.delivery_status]}</strong>
      </span>}
    </div>
    {!item.resolved_at && (operator ? <div className="incident-actions">
      {!item.acknowledged_at && <Button size="sm" disabled={disabled}
        onClick={() => action.mutate({ incident: item, action: 'acknowledge' })}>确认告警</Button>}
      {item.silenced ? <Button size="sm" variant="outline" disabled={disabled}
        onClick={() => action.mutate({ incident: item, action: 'unsilence' })}>取消静默</Button>
        : !item.acknowledged_at && <>
          <Select aria-label="静默时长" value={hours} disabled={disabled} onChange={(event) => setHours(Number(event.target.value))}>
            {[1, 4, 24].map((h) => <option key={h} value={h}>{h} 小时</option>)}
          </Select>
          <Button size="sm" variant="outline" disabled={disabled}
            onClick={() => action.mutate({ incident: item, action: 'silence', hours })}>静默通知</Button>
        </>}
      <small role="status">{item.unverified ? '等待有效观测，暂不发送提醒。'
        : item.acknowledged_at ? '已确认，停止重复提醒，等待观测恢复。'
          : '确认后停止重复提醒。静默只在所选时段内生效。'}</small>
    </div> : <small>仅机器操作员可确认和静默告警。</small>)}
    {action.error && <p className="machine-failure" role="alert">{action.error.message}</p>}
  </div>
}

type Row = { machine: Machine; alert: MachineAlert; item?: Incident }
function rowsFor(machine: Machine, items: Incident[], filter: string, linked?: string): Row[] {
  const history = items.filter((i) => i.hub_id === machine.id)
  if (filter === 'linked' || filter === 'resolved' || filter === 'unverified') {
    return history.filter((i) => filter === 'linked' ? i.id === linked
      : filter === 'resolved' ? !!i.resolved_at : i.unverified)
      .map((item) => ({ machine, item, alert: item.alert }))
  }
  const current = new Map(history.filter((i) => !i.resolved_at).map((i) => [i.alert.id, i]))
  return machine.alerts.map((alert) => ({ machine, alert, item: current.get(alert.id) }))
    .filter(({ item }) => filter === 'current' || (filter === 'pending' ? !item?.acknowledged_at && !item?.silenced
      : filter === 'acknowledged' ? item?.acknowledged_at : item?.silenced))
}

export function AlertDirectory({ machines, stale, search, onSearch, select, filter, onFilter, wallet, linked, expanded, onExpand }: {
  machines: Machine[]; stale: boolean; search: string; wallet: string | null
  onSearch: (query: string) => void; select: (target: DirectoryTarget) => void
  filter: string; onFilter: (filter: string) => void; linked?: string
  expanded?: string; onExpand: (id?: string) => void
}) {
  const history = useAlerts(wallet, linked)
  if (stale || machines.some((machine) => !machine.alerts)) {
    return <div role="status" className="machine-warning">当前告警状态未知，请刷新机器或检查后端版本。</div>
  }
  const term = search.trim().toLowerCase()
  const rows = machines.flatMap((machine) => rowsFor(machine, history.data?.items ?? [], filter, linked))
    .map((row) => {
      const { machine, alert } = row
      const issue = alert.target_kind === 'discovery'
        ? machine.discovery_issues?.find((item) => item.service_id === alert.target_id && item.reason === alert.detail) : undefined
      return { ...row, detail: issue ? reasonText(issue)[0] : alert.detail }
    })
    .filter(({ machine, alert, detail }) =>
      [...profileTerms(machine), machine.id, machine.display_name, machine.hostname, alert.target_id, alert.target_name,
        alert.code, alert.title, alert.detail, detail, alert.severity === 'critical' ? '严重' : '提醒']
        .some((value) => value?.toLowerCase().includes(term)))
    .sort((a, b) => filter === 'resolved' ? Date.parse(b.item!.resolved_at!) - Date.parse(a.item!.resolved_at!)
      : Number(b.alert.severity === 'critical') - Number(a.alert.severity === 'critical')
        || a.machine.id.localeCompare(b.machine.id) || a.alert.id.localeCompare(b.alert.id))
  const critical = rows.filter(({ alert }) => alert.severity === 'critical').length
  return <section className="surface-section service-directory alert-directory">
    <div className="section-heading">
      <h2>告警 <small>{rows.length} 条 · {critical} 条严重{history.data && (history.data.webhook_enabled ? ' · Webhook 已开启' : ' · 仅站内')}</small></h2>
      <div className="task-search">
        <Select aria-label="告警状态" value={filter} onChange={(e) => onFilter(e.target.value)}>
          {linked && <option value="linked">通知关联告警</option>}
          <option value="current">全部当前告警</option>
          <option value="pending">待处理</option>
          <option value="acknowledged">已确认</option>
          <option value="silenced">已静默</option>
          <option value="unverified">待核实</option>
          <option value="resolved">历史记录</option>
        </Select>
        <Input type="search" aria-label="搜索机器告警" placeholder="级别、机器、服务或任务" value={search}
          onChange={(event) => onSearch(event.target.value)} />
      </div>
    </div>
    {history.isError ? <div role="alert" className="machine-warning">无法刷新告警记录，处理操作已暂停。</div>
      : history.isPending ? <div role="status" className="machine-notice">正在读取告警记录…</div>
        : filter === 'unverified' ? <div className="machine-notice">缺少有效观测，恢复情况待核实。此期间暂停通知。</div>
          : filter === 'resolved' && <div className="machine-notice">每台机器显示近 90 天内最近 30 条已恢复或已停止监控的记录。</div>}
    {!rows.length && history.isSuccess && <div className="empty-state">{term ? '没有匹配的告警，请调整搜索条件。'
      : filter === 'linked' ? '此告警已过期或不在当前授权与筛选范围内。' : '当前范围内暂无符合条件的告警。'}</div>}
    {!!rows.length && <div className="service-columns" aria-hidden>
      <span>级别</span><span>告警 / 说明</span><span>机器 / 对象</span><span>观测时间</span><span>处理状态</span><span />
    </div>}
    {rows.map(({ machine, alert, detail, item }) => {
      const { target_kind: kind, target_id: id, target_name: name } = alert
      const instance = kind === 'machine' ? undefined : kind === 'discovery' ? 'discovered.' + id : id
      const severe = alert.severity === 'critical'
      const open = !!item && expanded === item.id
      return <div key={item?.id ?? JSON.stringify([machine.id, alert.id])}>
        <div className="service-row">
          <span className={severe ? 'is-problem' : 'is-warning'}><TriangleAlert size={15} aria-hidden />{severe ? '严重' : '提醒'}</span>
          <span><strong>{alert.title}</strong><small>{detail}</small></span>
          <span>{machine.display_name ?? machine.id} <small>{instance ? name : machine.id}</small></span>
          <span className="alert-time">{item?.monitoring_ended ? '结束时间' : item?.resolved_at ? '恢复时间' : alert.code === 'machine_offline' ? '最后心跳' : kind === 'task' ? '最近报告' : '最近观测'}
            {' '}<time>{time(item?.resolved_at ?? alert.observed_at)}</time></span>
          <button className="incident-toggle" disabled={!item || history.isError} aria-expanded={open}
            aria-label={alert.title + ' · ' + machine.id + ' · ' + state(item)}
            onClick={() => onExpand(open ? undefined : item?.id)}>
            {state(item)}{item && <ChevronDown size={15} />}
          </button>
          <button className="service-open" onClick={() => select({ hub: machine.id, name: instance ? name : alert.title,
            instance, systemTask: kind === 'system_task' ? id : undefined, alertId: item?.resolved_at ? undefined : alert.id })}>{targetActions[kind]}<ChevronRight size={15} /></button>
        </div>
        {open && history.isSuccess && <IncidentActions item={item} wallet={wallet} operator={!!machine.can_manage_alerts} />}
      </div>
    })}
  </section>
}
