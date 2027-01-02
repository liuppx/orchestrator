import { ArrowRight, ChevronRight } from 'lucide-react'
import { Input } from '../../components/ui/input'
import { profileTerms } from '../../platform/agents/machines'
import type { Machine, Workload } from '../../platform/agents/machines'
import type { DirectoryTarget } from './service-directory'
import { connection, sourceLabel } from './machine-labels'

function releaseState(machine: Machine, item: Workload, stale: boolean) {
  if (stale || machine.status !== 'online' || machine.inventory_stale || item.stale) {
    return { title: '等待更新', note: '历史清单', priority: 2 }
  }
  if (item.runtime_version === item.deploy_version) return { title: '版本一致', note: '无需发布', priority: 3 }
  if (!machine.operations_enabled || !item.target_revision || !item.capabilities.includes('deploy_instance')) {
    return { title: '仅查看', note: '请核对授权和本机清单', priority: 1 }
  }
  return { title: '待核对', note: '可在详情中确认部署', priority: 0 }
}

export function ReleaseDirectory({ machines, stale, search, onSearch, select }: {
  machines: Machine[]; stale: boolean; search: string; onSearch: (value: string) => void
  select: (target: DirectoryTarget) => void
}) {
  const term = search.trim().toLowerCase()
  const rows = machines.flatMap((machine) => machine.workloads
    .filter((item) => item.workload_type === 'service' && item.deploy_version)
    .map((item) => ({ machine, item, state: releaseState(machine, item, stale) })))
    .filter(({ machine, item, state }) => [...profileTerms(machine), machine.id, machine.display_name, machine.hostname,
      item.display_name, item.instance_id, item.runtime_version, item.deploy_version, state.title]
      .some((value) => value?.toLowerCase().includes(term)))
    .sort((a, b) => a.state.priority - b.state.priority
      || a.item.display_name.localeCompare(b.item.display_name, 'zh-CN') || a.machine.id.localeCompare(b.machine.id))
  return <section className="surface-section service-directory">
    <div className="section-heading">
      <h2>服务发布 <small>{rows.length} 项 · {rows.filter(({ state }) => state.priority === 0).length} 项待核对</small></h2>
      <Input type="search" aria-label="搜索发布清单" placeholder="服务、机器或版本" value={search}
        onChange={(event) => onSearch(event.target.value)} />
    </div>
    {!rows.length && <div className="empty-state">{term ? '没有匹配项，请调整搜索条件。'
      : '暂无指定目标版本的服务。请先在受管机器的运维清单中配置发布目标和健康检查。'}</div>}
    {!!rows.length && <div className="service-columns" aria-hidden>
      <span>服务 / 来源</span><span>机器</span><span>当前 → 目标版本</span><span>发布状态</span><span />
    </div>}
    {rows.map(({ machine, item, state }) =>
      <button key={JSON.stringify([machine.id, item.instance_id])} className="service-row"
        onClick={() => select({ hub: machine.id, instance: item.instance_id, name: item.display_name })}>
        <span><strong>{item.display_name}</strong><small>{sourceLabel(item)}</small></span>
        <span>{machine.display_name ?? machine.id}<small>{machine.id} · {stale ? '连接未知' : connection[machine.status]}</small></span>
        <span><code>{item.runtime_version ?? '未知'}</code> <ArrowRight className="inline" size={14} aria-label="部署到" /> <code>{item.deploy_version}</code></span>
        <span className={state.priority === 0 ? 'is-pending' : ''}>{state.title}<small>{state.note}</small></span>
        <span className="service-open">{state.priority === 0 ? '核对发布' : '查看详情'}<ChevronRight size={15} /></span>
      </button>)}
  </section>
}
