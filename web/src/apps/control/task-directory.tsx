import { PublicationStatus } from './task-publisher'
import { ChevronRight } from 'lucide-react'
import { Input } from '../../components/ui/input'
import { Select } from '../../components/ui/select'
import { profileTerms } from '../../platform/agents/machines'
import type { Machine, TaskReport, Workload } from '../../platform/agents/machines'
import { scheduleLabel } from '../../platform/core/schedule'
import { connection, observed } from './machine-labels'
import type { DirectoryTarget } from './service-directory'
import { diagnosis, duration, nextSlot, reportTime, taskStatus, time } from './task-labels'

function source(item: Workload) {
  if (item.task_revision) return 'Hub 托管 · v' + item.task_revision
  if (item.cron_observation) return '系统 cron · 只读'
  return item.capabilities.length ? 'Hub 托管' : 'Hub 托管 · 只读'
}

function runInfo(report: TaskReport) {
  const parts = []
  if ('trigger' in report) parts.push(report.trigger === 'manual' ? '手动' : '计划')
  if (report.duration_seconds != null) parts.push(duration(report.duration_seconds))
  if ('error_code' in report && report.error_code) parts.push(report.error_code)
  if (report.exit_code != null && report.exit_code !== 0) parts.push('退出码 ' + report.exit_code)
  if ('diagnosis' in report && report.diagnosis) parts.push(diagnosis[report.diagnosis])
  if ('blocked_count' in report && report.blocked_count) parts.push(report.blocked_count + ' 项受阻')
  return parts.join(' · ')
}

export function TaskDirectory({ wallet, machines, stale, search, onSearch, filter, onFilter, select }: {
  wallet: string | null; machines: Machine[]; stale: boolean; search: string; onSearch: (text: string) => void
  filter: string; onFilter: (value: string) => void; select: (target: DirectoryTarget) => void
}) {
  const term = search.trim().toLowerCase()
  const rows = machines.flatMap((machine) => machine.workloads
    .filter((item) => item.workload_type === 'task')
    .map((item) => {
      const historical = stale || machine.status !== 'online' || machine.inventory_stale || item.stale
      const report = item.cron_observation?.report ?? item.latest_run
      const failed = !historical && (report?.status === 'failed' || report?.status === 'needs_attention')
      const at = report && reportTime(report)
      const plan = item.schedule ? scheduleLabel(item.schedule) : observed(item)
      const info = report ? runInfo(report) : ''
      return { machine, item, historical, failed, report, at, plan, info }
    }))
    .filter(({ machine, item, report, plan, info, historical, failed }) =>
      (!filter || (filter === 'issues' ? failed : filter === 'history' ? historical
        : filter === 'cron' ? !!item.cron_observation : !item.cron_observation))
      && [...profileTerms(machine), machine.id, machine.hostname, machine.display_name,
        item.instance_id, item.display_name, plan, info, source(item), observed(item), report && taskStatus[report.status]]
        .some((value) => value?.toLowerCase().includes(term)))
    .sort((a, b) => Number(b.failed) - Number(a.failed) || Number(a.historical) - Number(b.historical)
      || a.item.display_name.localeCompare(b.item.display_name, 'zh-CN') || a.machine.id.localeCompare(b.machine.id))
  return <section className="surface-section service-directory task-directory">
    <div className="section-heading">
      <h2>任务 <small>{rows.length} 项 · {new Set(rows.map((row) => row.machine.id)).size} 台机器 · {stale ? '状态未知' : rows.filter((row) => row.failed).length + ' 项需关注'}</small></h2>
      <div className="task-search">
        <Select aria-label="筛选任务" value={filter} onChange={(event) => onFilter(event.target.value)}>
          <option value="">全部任务</option>
          <option value="issues">执行需关注</option>
          <option value="cron">系统 cron</option>
          <option value="hub">Hub 托管</option>
          <option value="history">观测已过期</option>
        </Select>
        <Input type="search" aria-label="搜索任务" placeholder="任务、机器、计划或错误码" value={search}
          onChange={(event) => onSearch(event.target.value)} />
      </div>
    </div>
    <PublicationStatus key={wallet} wallet={wallet} machines={machines} stale={stale} />
    {!rows.length && <div className="empty-state">{stale ? '任务状态未知，请刷新机器。' : filter || term
      ? '没有匹配的任务，请调整筛选或搜索条件。' : '当前范围内暂无已同步的任务。'}</div>}
    {!!rows.length && <div className="service-columns" aria-hidden>
      <span>任务 / 机器</span><span>来源 / 计划</span><span>最近结果 / 耗时</span>
      <span>执行或报告时间</span><span>预计下次 · 本地</span><span />
    </div>}
    {rows.map(({ machine, item, historical, failed, report, at, plan, info }) =>
      <button key={JSON.stringify([machine.id, item.instance_id])} className="service-row"
        onClick={() => select({ hub: machine.id, instance: item.instance_id, name: item.display_name })}>
        <span><strong>{item.display_name}</strong><small>{machine.display_name ?? machine.id} · {stale ? '连接未知' : connection[machine.status]}</small></span>
        <span>{source(item)}<small>{plan}</small></span>
        <span className={failed ? 'is-problem' : !historical && report?.status === 'succeeded' ? 'is-success' : ''}>
          {historical && '历史 · '}{report ? taskStatus[report.status] : '暂无报告'}
          {info && <small>{info}</small>}
        </span>
        <span><small className="task-mobile-label">{item.cron_observation ? '最近报告' : '最近执行'}</small>{at ? time.format(new Date(at)) : '—'}</span>
        <span><small className="task-mobile-label">预计下次</small>{nextSlot(item, historical)}
          {!historical && item.schedule && item.observed_state === 'running' && <small>{observed(item)}</small>}
        </span>
        <span className="service-open">查看任务<ChevronRight size={15} /></span>
      </button>)}
  </section>
}
