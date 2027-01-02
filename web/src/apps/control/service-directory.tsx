import { ChevronRight, TriangleAlert } from 'lucide-react'

import { Input } from '../../components/ui/input'
import { profileTerms } from '../../platform/agents/machines'
import type { DiscoveryIssue, Machine, MachineAlert, Workload } from '../../platform/agents/machines'
import { connection, observed, permissions, sourceLabel } from './machine-labels'

const reasons: Record<DiscoveryIssue['reason'], [string, string]> = {
  link_unavailable: ['活动链接不可用', '检查发布根目录下的同名软链接及其目标是否存在。'],
  invalid_release: ['版本目录不匹配', '检查链接是否指向同一根目录下该服务的标准版本目录。'],
  release_untrusted: ['发布目录未通过检查', '核对发布根目录和版本目录的属主，确保用户组和其他用户没有写权限。'],
  scripts_untrusted: ['脚本目录未通过检查', '检查 scripts 目录是否存在、属主是否正确，确保它不是软链接，且用户组和其他用户没有写权限。'],
  launcher_untrusted: ['启动脚本未通过检查', '核对 starter.sh 的属主、写权限和可读性。文件必须是普通文件，且不超过 1 MiB。'],
  install_pending: ['首次安装尚未完成', '请在机器上检查首次安装状态和配置，完成安装后等待重新发现。'],
  unit_unavailable: ['无法确认 systemd 单元', '核对完整单元名、作用域和读取权限，确认单元已加载且配置生效。'],
}

function reasonText(issue: DiscoveryIssue) {
  return Object.hasOwn(reasons, issue.reason)
    ? reasons[issue.reason] : ['发现异常', '请检查机器上的服务发现规则和 Hub 日志。']
}

export function DiscoveryWarning({ issue, stale }: { issue: DiscoveryIssue; stale: boolean }) {
  const [summary, guidance] = reasonText(issue)
  return <div className="machine-warning discovery-warning">
    <TriangleAlert size={16} aria-hidden />
    <div><strong>{issue.service_id} · {stale ? '历史记录 · ' : ''}{summary}</strong><p>{guidance}</p></div>
  </div>
}

const labels = { machines: '机器', alerts: '告警', services: '全部服务', tasks: '任务', releases: '发布', candidate: '待纳管', managed: '已纳管', issues: '发现异常' }
export type DirectoryView = keyof typeof labels
export type DirectoryTarget = { hub: string; instance?: string; name: string; alertId?: string }
type ServiceView = Exclude<DirectoryView, 'machines' | 'alerts' | 'tasks' | 'releases'>

const date = new Intl.DateTimeFormat('zh-CN', {
  month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit', second: '2-digit', hour12: false,
})

function alertTime(alert: MachineAlert) {
  if (!alert.observed_at) return '暂无有效时间'
  const at = Date.parse(alert.observed_at)
  if (!Number.isFinite(at)) return '暂无有效时间'
  const label = alert.code === 'machine_offline' ? '最后心跳' : alert.target_kind === 'task' ? '最近报告' : '最近观测'
  return <>{label} <time dateTime={alert.observed_at}>{date.format(at)}</time></>
}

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
    tasks: machines.reduce((count, m) => count + m.workloads.filter((item) => item.workload_type === 'task').length, 0),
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

const targetActions = { machine: '查看机器', service: '查看服务', task: '查看任务', discovery: '查看原因' }

function describeAlert(machine: Machine, alert: MachineAlert) {
  const issue = alert.target_kind === 'discovery'
    ? machine.discovery_issues?.find((item) => item.service_id === alert.target_id) : undefined
  return issue ? reasonText(issue)[0] : alert.detail
}

export function AlertDirectory({ machines, stale, search, onSearch, select }: {
  machines: Machine[]; stale: boolean; search: string
  onSearch: (query: string) => void; select: (target: DirectoryTarget) => void
}) {
  if (stale || machines.some((machine) => !machine.alerts)) {
    return <div role="status" className="machine-warning">当前告警状态未知，请刷新机器或检查后端版本。</div>
  }
  const term = search.trim().toLowerCase()
  const rows = machines.flatMap((machine) => machine.alerts.map((alert) => ({
    machine, alert, detail: describeAlert(machine, alert),
  }))).filter(({ machine, alert, detail }) =>
    [...profileTerms(machine), machine.id, machine.display_name, machine.hostname, alert.target_id, alert.target_name,
      alert.code, alert.title, alert.detail, detail, alert.severity === 'critical' ? '严重' : '提醒']
      .some((value) => value?.toLowerCase().includes(term)))
    .sort((a, b) => Number(b.alert.severity === 'critical') - Number(a.alert.severity === 'critical')
      || a.machine.id.localeCompare(b.machine.id) || a.alert.id.localeCompare(b.alert.id))
  const critical = rows.filter(({ alert }) => alert.severity === 'critical').length
  return <section className="surface-section service-directory alert-directory">
    <div className="section-heading">
      <h2>当前告警 <small>{new Set(rows.map(({ machine }) => machine.id)).size} 台机器 · {critical} 条严重 · {rows.length - critical} 条提醒</small></h2>
      <Input type="search" aria-label="搜索机器告警" placeholder="级别、机器、服务或任务" value={search}
        onChange={(event) => onSearch(event.target.value)} />
    </div>
    {!rows.length && <div className="empty-state">{term ? '没有匹配的告警，请调整搜索条件。'
      : machines.length ? '当前范围内暂无告警。' : '没有符合筛选条件的机器。'}</div>}
    {!!rows.length && <div className="service-columns" aria-hidden>
      <span>级别</span><span>告警 / 说明</span><span>机器 / 对象</span><span>观测时间</span><span />
    </div>}
    {rows.map(({ machine, alert, detail }) => {
      const { target_kind: kind, target_id: id, target_name: name } = alert
      const instance = kind === 'machine' ? undefined : kind === 'discovery' ? 'discovered.' + id : id
      const severe = alert.severity === 'critical'
      return <button key={JSON.stringify([machine.id, alert.id])} className="service-row"
        onClick={() => select({ hub: machine.id, name: instance ? name : alert.title, instance, alertId: alert.id })}>
        <span className={severe ? 'is-problem' : 'is-warning'}><TriangleAlert size={15} aria-hidden />{severe ? '严重' : '提醒'}</span>
        <span><strong>{alert.title}</strong><small>{detail}</small></span>
        <span>{machine.display_name ?? machine.id} <small>{instance ? name : machine.id}</small></span>
        <span className="alert-time">{alertTime(alert)}</span>
        <span className="service-open">{targetActions[kind]}<ChevronRight size={15} /></span>
      </button>
    })}
  </section>
}
