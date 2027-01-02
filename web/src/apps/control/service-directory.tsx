import { ChevronRight, TriangleAlert } from 'lucide-react'

import { Input } from '../../components/ui/input'
import { profileTerms } from '../../platform/agents/machines'
import type { DiscoveryIssue, Machine, Workload } from '../../platform/agents/machines'
import { connection, observed, permissions, reasonText, sourceLabel } from './machine-labels'

export function DiscoveryWarning({ issue, stale }: { issue: DiscoveryIssue; stale: boolean }) {
  const [summary, guidance] = reasonText(issue)
  return <div className="machine-warning discovery-warning">
    <TriangleAlert size={16} aria-hidden />
    <div><strong>{issue.service_id} · {stale ? '历史记录 · ' : ''}{summary}</strong><p>{guidance}</p></div>
  </div>
}

const labels = { machines: '机器', alerts: '告警', services: '全部服务', tasks: '任务', releases: '发布', candidate: '待纳管', managed: '已纳管', issues: '发现异常' }
export type DirectoryView = keyof typeof labels
export type DirectoryTarget = { hub: string; instance?: string; name: string; alertId?: string; systemTask?: string }
type ServiceView = Exclude<DirectoryView, 'machines' | 'alerts' | 'tasks' | 'releases'>

function services(machine: Machine) {
  return machine.workloads.filter((item) => item.workload_type === 'service')
}

export function ServiceViews({ machines, view, select, stale }: {
  machines: Machine[]; view: DirectoryView; stale: boolean; select: (view: DirectoryView) => void
}) {
  const all = machines.flatMap(services)
  const candidate = all.filter((item) => item.management === 'candidate').length
  const unknown = stale || machines.some((machine) => !machine.alerts)
  const critical = machines.some((machine) => machine.alerts?.some((alert) => alert.severity === 'critical'))
  const totals = {
    releases: all.filter((item) => item.deploy_version).length,
    tasks: machines.reduce((count, m) => count + m.workloads.filter((item) => item.workload_type === 'task').length + (m.system_tasks?.length ?? 0), 0),
    machines: machines.length, services: all.length, candidate, managed: all.length - candidate,
    issues: machines.reduce((count, m) => count + (m.discovery_issues?.length ?? 0), 0),
    alerts: unknown ? null : machines.reduce((count, m) => count + m.alerts.length, 0),
  }
  return <div className="service-views" role="group" aria-label="运维视图">
    {(Object.keys(labels) as DirectoryView[]).map((key) =>
      <button key={key} aria-pressed={key === view} onClick={() => select(key)}>
        {labels[key]}<span className={key === 'alerts' && critical && !unknown ? 'has-critical'
          : (key === 'issues' || key === 'alerts') && totals[key] ? 'has-issues' : ''}>{totals[key] ?? '—'}</span>
      </button>)}
  </div>
}

type Row = { hub: string; name: string; machine: Machine; instance: string } & (
  { item: Workload; issue?: never } | { item?: never; issue: DiscoveryIssue }
)

function entries(machine: Machine, view: ServiceView): Row[] {
  const hub = machine.id
  if (view === 'issues') {
    return (machine.discovery_issues ?? []).map((issue) => ({
      issue, hub, machine, instance: 'discovered.' + issue.service_id, name: issue.service_id,
    }))
  }
  return services(machine)
    .filter((item) => view === 'services' || (item.management === 'candidate' ? 'candidate' : 'managed') === view)
    .map((item) => ({ item, hub, machine, instance: item.instance_id, name: item.display_name }))
}

export function ServiceDirectory({ machines, view, stale, search, onSearch, select }: {
  machines: Machine[]; view: ServiceView; stale: boolean
  search: string; onSearch: (query: string) => void; select: (target: DirectoryTarget) => void
}) {
  const term = search.trim().toLowerCase()
  const rows = machines.flatMap((machine) => entries(machine, view))
    .filter(({ hub, name, machine, item, instance }) =>
      [...profileTerms(machine), hub, name, machine.display_name, machine.hostname, instance, item?.runtime_version, item?.service_unit]
        .some((value) => value?.toLowerCase().includes(term)))
    .sort((a, b) => a.name.localeCompare(b.name, 'zh-CN') || a.hub.localeCompare(b.hub))
  return <section className="surface-section service-directory">
    <div className="section-heading">
      <h2>{labels[view]} <small>{rows.length} 项 · {new Set(rows.map((row) => row.hub)).size} 台机器</small></h2>
      <Input type="search" aria-label="搜索服务清单" placeholder="服务、机器、IP、版本或单元" value={search}
        onChange={(event) => onSearch(event.target.value)} />
    </div>
    {!rows.length && <div className="empty-state">{term ? '没有匹配项，请调整搜索条件。'
      : view === 'issues' ? '当前清单没有上报发现异常。' : '当前清单没有此类服务。'}</div>}
    {!!rows.length && <div className="service-columns" aria-hidden>
      <span>服务 / 来源</span><span>机器</span><span>{view === 'issues' ? '原因' : '版本 / 状态'}</span>
      <span>{view === 'issues' ? '处理方式' : '管理状态'}</span><span />
    </div>}
    {rows.map(({ machine, hub, name, item, issue, instance }) => {
      const historical = stale || machine.status !== 'online' || machine.inventory_stale || !!item?.stale
      const pending = item?.management === 'candidate'
      const review = !historical && machine.operations_enabled && pending && item.capabilities.includes('adopt_service')
      return <button key={JSON.stringify([hub, instance])} className="service-row"
        onClick={() => select({ hub, name, instance })}>
        <span><strong>{name}</strong><small>{item ? sourceLabel(item) : '本机发现规则'}</small></span>
        <span>{machine.display_name ?? hub}<small>{machine.display_name && machine.display_name !== hub && hub + ' · '}{stale ? '连接未知' : connection[machine.status]}</small></span>
        {item ? <>
          <span><code>{item.runtime_version ?? '—'}</code>
            <small className={!historical && ['error', 'degraded'].includes(item.observed_state) ? 'is-problem' : ''}>
              {historical ? '历史状态 · ' : ''}{observed(item)}
            </small>
          </span>
          <span className={pending ? 'is-pending' : ''}>{pending ? '待纳管' : '已纳管'}
            <small>{item.management ? permissions(item) : item.capabilities.length ? '按清单授权' : '只读监控'}</small>
          </span>
        </> : <>
          <span className="is-pending">{historical ? '历史记录 · ' : ''}{reasonText(issue)[0]}</span>
          <span>本机排查</span>
        </>}
        <span className="service-open">{issue ? '查看原因' : review ? '核对纳管' : '查看详情'}<ChevronRight size={15} /></span>
      </button>
    })}
  </section>
}
