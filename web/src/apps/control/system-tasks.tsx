import { useEffect, useRef, useState } from 'react'
import { Button } from '../../components/ui/button'
import { Input } from '../../components/ui/input'
import { Select } from '../../components/ui/select'
import { profileTerms, useSystemTaskChange } from '../../platform/agents/machines'
import type { Machine, SystemTask } from '../../platform/agents/machines'
import { time } from './task-labels'

const sources = { cron: '系统 cron', user_cron: '账号 crontab', systemd: 'systemd timer' }
const statuses = { present: '计划存在', unknown: '待核实', missing: '计划缺失' }

function when(value?: string) {
  return value && Number.isFinite(Date.parse(value)) ? time.format(new Date(value)) : '—'
}

function plan(job: SystemTask) {
  if (job.source === 'systemd') return '由 systemd 调度'
  return [job.expression, job.timezone ?? '时区待核实'].join(' · ')
}

type Target = { machine: Machine; job: SystemTask }

function ConfirmMonitor({ target, cancel, confirm, disabled, error }: {
  target: Target; cancel: () => void; confirm: () => void; disabled: boolean; error?: string
}) {
  const { machine, job } = target
  const dialog = useRef<HTMLDialogElement>(null)
  useEffect(() => {
    const element = dialog.current
    element?.showModal()
    return () => element?.close()
  }, [])
  return <dialog ref={dialog} className="machine-confirm" aria-labelledby="monitor-title" onCancel={cancel}>
    <h2 id="monitor-title">{job.managed ? '解除纳管' : '纳管系统计划'}「{job.name}」？</h2>
    <p>目标机器　<strong>{machine.display_name ?? machine.id}</strong></p>
    <p>Hub ID　{machine.id}</p>
    <p>{sources[job.source]} · {plan(job)}</p>
    <p>{job.managed ? '停止跟踪计划缺失。仍可发现的计划会回到待纳管列表。' : '开始跟踪该计划。完整扫描发现计划缺失时，控制台会发出告警。'}</p>
    <p>系统继续按原计划执行，控制台不会修改或触发任务。</p>
    {error && <p className="machine-failure" role="alert">{error}</p>}
    <div>
      <Button variant="outline" onClick={cancel}>取消</Button>
      <Button disabled={disabled} onClick={confirm}>{job.managed ? '确认解除纳管' : '确认纳管'}</Button>
    </div>
  </dialog>
}

export function SystemTasks({ machines, wallet, stale, focus }: {
  machines: Machine[]; wallet: string | null; stale: boolean; focus?: string
}) {
  const [filter, setFilter] = useState('')
  const [search, setSearch] = useState('')
  const [target, setTarget] = useState<Target>()
  const [notice, setNotice] = useState('')
  const change = useSystemTaskChange(wallet)
  const term = search.trim().toLowerCase()
  const all = machines.flatMap((machine) => (machine.system_tasks ?? []).map((job) => ({ machine, job })))
  const current = target && all.find(({ machine, job }) => machine.id === target.machine.id && job.id === target.job.id)
  const changed = !!target && (!current || !current.machine.can_manage_system_tasks || stale ||
    current.machine.inventory_stale || current.machine.status !== 'online' || current.job.revision !== target.job.revision ||
    current.job.status !== target.job.status || current.job.managed !== target.job.managed)
  const incomplete = machines.flatMap((m) => m.task_discovery?.sources.filter((s) => !s.complete || !m.task_discovery?.fresh)
    .map((s) => (m.display_name ?? m.id) + ' · ' + sources[s.source]) ?? [])
  const rows = all.filter(({ machine, job }) => focus ? job.id === focus
    : (!filter || (filter === 'managed' ? job.managed : filter === 'candidate' ? !job.managed : job.status === filter))
      && [...profileTerms(machine), machine.display_name, machine.id, machine.hostname, job.name, sources[job.source], plan(job)]
        .some((v) => v?.toLowerCase().includes(term)))
    .sort((a, b) => Number(b.job.status === 'missing') - Number(a.job.status === 'missing')
      || a.machine.id.localeCompare(b.machine.id) || a.job.name.localeCompare(b.job.name))
  function confirm() {
    if (!target || changed || change.isPending) return
    change.mutate({ hub: target.machine.id, job: target.job }, {
      onSuccess: () => {
        setNotice(target.job.name + (target.job.managed ? ' 已解除纳管。' : ' 已纳管，开始跟踪计划缺失。'))
        setTarget(undefined)
      },
    })
  }
  return <section className="surface-section service-directory system-tasks">
    <div className="section-heading">
      <h2>系统计划 <small>{focus ? '只读观测' : all.filter((r) => !r.job.managed).length + ' 项待纳管 · ' + all.filter((r) => r.job.managed).length + ' 项已纳管'}</small></h2>
      {!focus && <div className="task-search">
        <Select aria-label="筛选系统计划" value={filter} onChange={(e) => setFilter(e.target.value)}>
          <option value="">全部计划</option><option value="candidate">待纳管</option><option value="managed">已纳管</option>
          <option value="missing">计划缺失</option><option value="unknown">待核实</option>
        </Select>
        <Input type="search" aria-label="搜索系统计划" placeholder="计划名称、来源或机器" value={search} onChange={(e) => setSearch(e.target.value)} />
      </div>}
    </div>
    <div className="system-note">纳管后跟踪计划是否存在。触发时间由调度器提供，执行结果需另接任务报告。时间按浏览器本地时区展示。</div>
    {!!incomplete.length && <div className="machine-warning" role="status">以下来源扫描不完整或已过期，缺失状态待核实。{incomplete.join('、')}</div>}
    {notice && <div role="status" className="machine-notice">{notice}</div>}
    {!rows.length && <div className="empty-state">{focus ? '当前清单中已找不到该计划。'
      : filter || term ? '没有匹配的计划。' : machines.some((m) => m.task_discovery?.sources.length)
        ? '本次扫描未发现其他系统计划。' : '尚未启用任务发现。请在目标 Hub 配置 HUB_TASK_DISCOVERY 并重启。'}</div>}
    {!!rows.length && <div className="service-columns" aria-hidden>
      <span>计划 / 来源</span><span>机器 / Hub ID</span><span>观测状态</span><span>上次 / 下次触发</span><span>纳管操作</span>
    </div>}
    {rows.map(({ machine, job }) => {
      const state = stale || machine.inventory_stale || machine.status !== 'online' ? 'unknown' : job.status
      const disabled = stale || change.isPending || machine.inventory_stale || machine.status !== 'online' || (!job.managed && state !== 'present')
      return <div className="service-row" key={machine.id + '/' + job.id}>
        <span><strong>{job.name}</strong><small>{sources[job.source]} · {plan(job)}</small></span>
        <span>{machine.display_name ?? machine.id}<small>{machine.id}</small></span>
        <span className={state === 'missing' ? 'is-problem' : state === 'unknown' ? 'is-warning' : ''}>
          {statuses[state]}<small>{job.managed ? '已纳管' : '待纳管'}</small>
        </span>
        <span>上次 {when(job.last_at)}<small>下次 {state === 'present' ? when(job.next_at) : '—'}</small></span>
        {machine.can_manage_system_tasks
          ? <Button size="sm" variant={job.managed ? 'outline' : 'default'} disabled={disabled}
              aria-label={job.name + (job.managed ? ' 解除纳管' : ' 纳管')}
              onClick={() => { change.reset(); setNotice(''); setTarget({ machine, job }) }}>
              {job.managed ? '解除纳管' : '纳管'}
            </Button> : <span>只读</span>}
      </div>
    })}
    {target && <ConfirmMonitor target={target} cancel={() => setTarget(undefined)} confirm={confirm}
      disabled={change.isPending || changed} error={changed ? '清单或权限已变化，请取消后重新核对。' : change.error?.message} />}
  </section>
}
