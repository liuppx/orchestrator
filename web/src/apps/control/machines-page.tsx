import { useEffect, useRef, useState } from 'react'
import { ArrowLeft, ChevronRight, History, RefreshCw, Server } from 'lucide-react'

import { Badge } from '../../components/ui/badge'
import { Button } from '../../components/ui/button'
import { Input } from '../../components/ui/input'
import { profileMatches, profileTerms, isActive, useMachineCommand, useMachineOperations, useMachines } from '../../platform/agents/machines'
import type { Machine, MachineProfile, MachineEvent, MachineOperation, Workload } from '../../platform/agents/machines'
import { usePlatformSession } from '../../platform/auth/queries'
import { scheduleLabel } from '../../platform/core/schedule'
import { NewTask, EditTask } from './task-publisher'
import { TaskHistory } from './task-history'
import { ReleaseDirectory } from './release-directory'
import { SystemTasks } from './system-tasks'
import { TaskDirectory } from './task-directory'
import { nextSlot } from './task-labels'
import { MachineEnrollment } from './machine-enrollment'
import { actionName, connection, observed, permissions, sourceLabel } from './machine-labels'
import { linkedIncident } from '../../platform/agents/alerts'
import { AlertDirectory } from './alert-directory'
import { DiscoveryWarning, ServiceDirectory, ServiceViews } from './service-directory'
import type { DirectoryView, DirectoryTarget } from './service-directory'
import { MachineFilters, ProfileSummary } from './machine-profile'
import type { ProfileFilters } from './machine-profile'
import { MachineRename } from './machine-rename'
import { ResourceStrip } from './machine-resources'
import './machines.css'

const resultNames: Record<string, string> = {
  pending: '等待接收', queued: '排队中', running: '执行中', succeeded: '成功', failed: '失败',
  rejected: '已拒绝', unknown: '结果未知', expired: '已过期', cancelled: '已取消', superseded: '已替代',
}
const time = new Intl.DateTimeFormat('zh-CN', {
  month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit', second: '2-digit', hour12: false,
})

function elapsed(seconds?: number) {
  if (seconds == null) return null
  const minutes = Math.floor(seconds / 60)
  if (minutes < 1) return '已运行不足 1 分钟'
  const hours = Math.floor(minutes / 60)
  return '已运行 ' + (hours ? hours + ' 小时 ' : '') + minutes % 60 + ' 分钟'
}

function ActivityResult({ event }: { event: MachineEvent }) {
  const variant = event.status === 'succeeded' ? 'success' : isActive(event) ? 'muted' : 'danger'
  return <Badge variant={variant}>{resultNames[event.status] ?? event.status}</Badge>
}

type Intent = { item: Workload; operation: MachineOperation; requestId: string }

function ConfirmAction({ machine, intent, cancel, confirm, disabled }: {
  machine: Machine; intent: Intent; cancel: () => void; confirm: () => void; disabled: boolean
}) {
  const dialog = useRef<HTMLDialogElement>(null)
  const { operation, item } = intent
  const label = actionName(operation, item)
  const updated = machine.workloads.find((entry) => entry.instance_id === item.instance_id)
  const changed = !updated?.capabilities.includes(operation) || updated.stale || item.target_revision !== updated.target_revision
  useEffect(() => {
    const element = dialog.current
    element?.showModal()
    return () => element?.close()
  }, [])
  return (
    <dialog className="machine-confirm" ref={dialog} onCancel={cancel} aria-labelledby="confirm-operation">
      <h2 id="confirm-operation">确认{label}「{item.display_name}」？</h2>
      <p>目标机器 <strong>{machine.display_name ?? machine.id}</strong></p>
      <p>Hub ID　{machine.id}　{machine.hostname}</p>
      {item.service_source && <p>服务来源　{sourceLabel(item)}</p>}
      {operation === 'adopt_service' && <>
        <p>纳管后允许 <strong>{permissions(item)}</strong></p>
        <p>本次只登记管理权限，不改变服务的运行状态。</p>
      </>}
      {operation === 'unmanage_service' && <p>将收回控制台的启停权限。服务继续运行，并回到待纳管列表。</p>}
      {item.runtime_version && <p>当前版本 {item.runtime_version}</p>}
      {operation === 'deploy_instance' && <p>将从 <strong>{item.runtime_version ?? '当前版本未知'}</strong> 部署到 <strong>{item.deploy_version}</strong> 并执行健康检查。发布可能中断服务，请先确认回退方案。</p>}
      {operation === 'run_instance_once' && <p>将立即执行一次本机脚本，已有计划保持不变。</p>}
      {item.schedule && operation === 'start_instance' && <p>{scheduleLabel(item.schedule)}。请先停用原有的定时触发器，避免重复执行。</p>}
      {item.workload_type === 'service' && ['stop_instance', 'restart_instance'].includes(operation) && <p>此操作会中断服务，请确认当前处于维护窗口。</p>}
      {(disabled || changed) && <p role="alert">机器状态或清单已变化，请取消并刷新。</p>}
      <div>
        <Button variant="outline" onClick={cancel}>取消</Button>
        <Button onClick={confirm} disabled={disabled || changed}>确认{label}</Button>
      </div>
    </dialog>
  )
}

function MachineDetail({ machine, wallet, stale, focus, onRenamed, onProfileSaved }: {
  machine: Machine; wallet: string | null; stale: boolean; focus?: DirectoryTarget; onRenamed?: () => void
  onProfileSaved?: (profile: MachineProfile) => void
}) {
  const { history, resources, dispatch } = useMachineOperations(wallet, machine.id)
  const [intent, setIntent] = useState<Intent | null>(null)
  const [readCommand, setReadCommand] = useState<{ id: string; operation: 'get_instance_logs' | 'diagnose_instance' } | null>(null)
  const command = useMachineCommand(wallet, machine.id, readCommand?.id, Boolean(readCommand))
  const workloads = focus
    ? machine.workloads.filter((item) => item.instance_id === focus.instance)
    : machine.workloads
  const issues = (machine.discovery_issues ?? []).filter((issue) => !focus || 'discovered.' + issue.service_id === focus.instance)
  const events = history.data ?? []
  const visibleEvents = focus ? events.filter((event) => event.instance_id === focus.instance) : events
  const busy = events.find(isActive)
  const outdated = stale || machine.status !== 'online' || machine.inventory_stale !== false
  const disabled = outdated || !machine.operations_enabled || !!busy || dispatch.isPending || !history.isSuccess
  const details = [machine.operating_system, machine.architecture, machine.cpu_count && machine.cpu_count + ' 核',
    machine.hub_version && 'Hub ' + machine.hub_version, machine.protocol_version && '协议 ' + machine.protocol_version].filter(Boolean).join(' · ')
  function confirm() {
    if (!intent || disabled) return
    dispatch.mutate({
      operation: intent.operation, target_instance_id: intent.item.instance_id,
      target_revision: intent.item.target_revision, request_id: intent.requestId,
    })
    setIntent(null)
  }
  async function invoke(item: Workload, operation: MachineOperation) {
    const requestId = crypto.randomUUID()
    if (operation === 'get_instance_logs' || operation === 'diagnose_instance') {
      setReadCommand(null)
      try {
        const receipt = await dispatch.mutateAsync({ operation, target_instance_id: item.instance_id, target_revision: item.target_revision, request_id: requestId })
        setReadCommand({ id: receipt.command_id, operation })
      } catch {
        // Shared mutation state renders the error in the machine detail.
      }
      return
    }
    setReadCommand(null)
    setIntent({ item, operation, requestId })
  }
  return (
    <div className="machine-detail">
      <section className="surface-section">
        <div className="machine-title">
          <div>
            <div className="machine-name">
              <h2>{machine.display_name ?? machine.id}</h2>
              {machine.can_rename && onRenamed && <MachineRename machine={machine} wallet={wallet}
                disabled={stale || !!busy || dispatch.isPending} onSaved={onRenamed} />}
            </div>
            <p>Hub ID　{machine.id}{machine.hostname && machine.hostname !== machine.id && ' · 主机名 ' + machine.hostname}</p>
            {details && <p>{details}</p>}
          </div>
          <div><Badge variant={!stale && machine.status === 'online' ? 'success' : 'muted'}>{stale ? '连接未知' : connection[machine.status]}</Badge>
            <p>{machine.last_seen_at ? '最近心跳 ' + time.format(new Date(machine.last_seen_at)) : '等待首次心跳'}</p>
          </div>
        </div>
        <ProfileSummary machine={machine} wallet={wallet} disabled={stale || dispatch.isPending} onSaved={onProfileSaved} />
        {machine.status === 'offline' && <div className="machine-warning">Hub 心跳超时，当前仅显示上次上报的状态，操作已暂停。</div>}
        {machine.status === 'online' && machine.inventory_stale && <div role="status" className="machine-warning">Hub 在线，清单尚未更新。操作已暂停，请检查 Hub 同步和机器时钟。</div>}
        {!focus && <ResourceStrip snapshot={machine.resources} points={resources.data ?? []}
          error={resources.isError} stale={machine.resources_stale || stale} />}
        <div className="machine-inventory">
          <strong>{machine.inventory_revision ? '清单 #' + machine.inventory_revision : '等待首次清单'}</strong>
          {machine.inventory_captured_at && <span>{outdated ? '上次采集 ' : '采集于 '}{time.format(new Date(machine.inventory_captured_at))}</span>}
        </div>
        {busy && <div className="machine-notice" role="status">{actionName(busy.operation, machine.workloads.find((item) => item.instance_id === busy.instance_id))} · {resultNames[busy.status]}，完成后自动更新。</div>}
        {dispatch.isPending && <div role="status" className="machine-notice">正在提交操作…</div>}
        {readCommand?.operation === 'get_instance_logs' && <section className="machine-result" aria-live="polite">
          <div className="section-heading"><h3>服务日志</h3>{command.data ? <Badge variant={command.data.status === 'succeeded' ? 'success' : 'muted'}>{resultNames[command.data.status] ?? command.data.status}</Badge> : <Badge variant="muted">{command.isError ? '读取失败' : '查询中'}</Badge>}</div>
          {command.isError && <p role="alert">无法读取日志结果，请检查执行记录。</p>}
          {command.data?.status === 'succeeded' && command.data.result && <>
            <p>{String(command.data.result.unit ?? '')} · {Number(command.data.result.line_count ?? 0)} 行{command.data.result.truncated ? ' · 已截断' : ''}</p>
            <pre>{String(command.data.result.lines ?? '') || '该服务当前启动周期没有日志。'}</pre>
          </>}
          {command.data?.status === 'succeeded' && !command.data.result && <p>日志正文已超过保留时限，请重新读取。</p>}
          {command.data && ['failed', 'rejected', 'unknown', 'expired'].includes(command.data.status) && <p role="alert">读取失败{command.data.error_code ? ' · ' + command.data.error_code : ''}</p>}
        </section>}
        {readCommand?.operation === 'diagnose_instance' && <section className="machine-result" aria-live="polite">
          <div className="section-heading"><h3>服务诊断</h3>{command.data ? <Badge variant={command.data.status === 'succeeded' ? 'success' : 'muted'}>{resultNames[command.data.status] ?? command.data.status}</Badge> : <Badge variant="muted">{command.isError ? '读取失败' : '查询中'}</Badge>}</div>
          {command.data?.status === 'succeeded' && command.data.result && <p>
            {String(command.data.result.diagnosis_code ?? '诊断完成')} · {String(command.data.result.health_status ?? '状态未知')}
            {command.data.result.port ? ' · 本机端口 ' + String(command.data.result.port) : ''}
          </p>}
          {command.isError && <p role="alert">无法读取诊断结果，请检查执行记录。</p>}
          {command.data && ['failed', 'rejected', 'unknown', 'expired'].includes(command.data.status) && <p role="alert">诊断未完成{command.data.error_code ? ' · ' + command.data.error_code : ''}</p>}
        </section>}
        {dispatch.error && <div role="alert" className="inline-error">
          {dispatch.error.message}。操作结果需要核实时，请先更新执行记录。
          <Button variant="outline" size="sm" onClick={async () => {
            const result = await history.refetch()
            if (!result.isError) dispatch.reset()
          }}>核对执行记录</Button>
        </div>}
        {issues.map((issue) => <DiscoveryWarning key={issue.service_id} issue={issue} stale={outdated} />)}
        {focus && !issues.length && !workloads.length && <div role="status" className="machine-warning">
          当前清单中已找不到该对象，请返回列表核对最新状态。
        </div>}
        {!focus && machine.status === 'online' && !machine.operations_enabled && <div className="empty-state">当前 Hub 仅上报主机或运行时信息。要管理服务和任务，可在本机启用服务发现或配置 HUB_OPERATIONS_FILE。</div>}
        {!focus && !outdated && machine.operations_enabled && !workloads.length && !issues.length && <div className="empty-state">已连接。未发现符合条件的服务或任务，请检查本机发现规则和运维清单。</div>}
        {(['service', 'candidate', 'task'] as const).map((kind) => {
          const rows = workloads.filter((item) => (item.management === 'candidate' ? 'candidate' : item.workload_type) === kind)
          if (!rows.length) return null
          return <div key={kind}>
            <h3 className="machine-group">{{ service: '已纳管服务', candidate: '待纳管服务', task: '任务' }[kind]} <span>{rows.length}</span></h3>
            {kind === 'candidate' && <p className="machine-discovery-note">
              {rows.some((item) => item.capabilities.includes('adopt_service'))
                ? '请核对来源和允许的操作。确认纳管不会启动或重启服务。'
                : '当前钱包仅可查看，请联系该机器的纳管管理员。'}
            </p>}
            {rows.map((item) => {
              const expired = outdated || item.stale !== false || !item.target_revision
              const last = events.find((event) => event.instance_id === item.instance_id)
              const detail = item.cron_observation ? '系统 cron · ' + (item.schedule ? scheduleLabel(item.schedule) : '无法确认计划')
                : kind === 'task' ? item.schedule ? scheduleLabel(item.schedule) : '仅手动触发'
                : [sourceLabel(item), item.runtime_version, item.port && '端口 ' + item.port, elapsed(item.uptime_seconds)].filter(Boolean).join(' · ')
              return <div className="machine-workload" key={item.instance_id}>
                <div>
                  <div className="machine-name">
                    <strong>{item.display_name}</strong>
                    <Badge variant={expired || item.cron_observation ? 'muted' : item.observed_state === 'running' ? 'success' : ['error', 'degraded'].includes(item.observed_state) ? 'danger' : 'muted'}>
                      {expired ? '历史状态 · ' : ''}{observed(item)}
                    </Badge>
                  </div>
                  <p>{detail} · {kind !== 'task' && item.probe && item.probe !== 'none' ? '探测于 ' : '观测于 '}{time.format(new Date(item.observed_at))}</p>
                  {kind === 'task' && item.schedule && <p>预计下次（本地时间） · {nextSlot(item, expired)}</p>}
                  {item.task_revision && <EditTask machine={machine} item={item} wallet={wallet} disabled={disabled || expired} />}
                  {kind === 'task' && <TaskHistory wallet={wallet} hub={machine.id} item={item} />}
                  {item.management && <p className="machine-permissions">
                    {kind === 'candidate' ? '纳管后允许' : '本机授权'}　{permissions(item)}
                  </p>}
                  {!outdated && expired && <p className="machine-failure">观测已过期，等待 Hub 更新后再操作。</p>}
                  {item.deploy_version && item.deploy_version !== item.runtime_version && <p>待部署 {item.deploy_version}</p>}
                  {last && <p className={!isActive(last) && last.status !== 'succeeded' ? 'machine-failure' : ''}>{actionName(last.operation, item)} · {resultNames[last.status]}　{time.format(new Date(last.at))}</p>}
                </div>
                <div className="machine-actions">
                  {!item.capabilities.length && <span>只读</span>}
                  {item.capabilities.map((action) =>
                    <Button key={action} size="sm" disabled={disabled || expired}
                      variant={action === 'adopt_service' || action === 'deploy_instance' ? 'default' : action === 'unmanage_service' ? 'ghost' : 'outline'}
                      onClick={() => invoke(item, action)}>
                      {actionName(action, item)}
                    </Button>)}
                </div>
              </div>
            })}
          </div>
        })}
      </section>
      <section className="surface-section">
        <div className="section-heading"><h2><History className="mr-2 inline h-4 w-4" />执行记录</h2>
          <Button variant="ghost" size="sm" onClick={() => void history.refetch()} disabled={history.isFetching}>更新记录</Button>
        </div>
        {history.error ? <div className="inline-error" role="alert">无法获取执行记录，操作已暂停。请稍后重试。</div>
          : !visibleEvents.length && <div className="empty-state">{history.isLoading ? '正在读取…' : focus
            ? '这台机器最近 30 条记录中没有该对象的操作。' : '尚无操作。手动操作和定时执行结果会显示在这里。'}</div>}
        {visibleEvents.map((event) => {
          const item = machine.workloads.find((entry) => entry.instance_id === event.instance_id)
          return <div className="machine-event" key={event.id}>
            <time dateTime={event.at}>{time.format(new Date(event.at))}</time>
            <div><strong>{item?.display_name ?? event.instance_id}</strong> · {actionName(event.operation, item)}
              <p className="machine-command-id">{event.operation === 'schedule' ? '运行' : '命令'} ID　{event.id}</p>
              {event.status === 'unknown' && <p className="machine-failure">操作可能已生效，请核对机器状态，避免重复执行。</p>}
              {event.error_code === 'STALE_TARGET' && <p>目标已变化或观测过期，未执行。请刷新后重新确认。</p>}
              {event.error_code === 'DEPLOY_ROLLED_BACK' && <p>发布失败，旧版本已恢复并通过健康检查。</p>}
              {event.error_code === 'DEPLOY_RECOVERY_FAILED' && <p className="machine-failure">发布失败，旧版本未能确认恢复。请立即检查机器上的进程、版本和发布日志。</p>}
              {(event.error_code || event.exit_code != null) && <p>{[event.error_code, event.exit_code != null && '退出码 ' + event.exit_code].filter(Boolean).join(' · ')}</p>}
            </div>
            <ActivityResult event={event} />
          </div>
        })}
      </section>
      {intent && <ConfirmAction machine={machine} intent={intent} cancel={() => setIntent(null)} confirm={confirm} disabled={disabled} />}
    </div>
  )
}

export function MachinesPage() {
  const { session } = usePlatformSession()
  return <MachineWorkspace key={session.walletId} wallet={session.walletId} />
}

function MachineWorkspace({ wallet }: { wallet: string | null }) {
  const query = useMachines(wallet)
  const [selectedId, setSelectedId] = useState('')
  const [search, setSearch] = useState('')
  const [linked] = useState(linkedIncident)
  const [view, setView] = useState<DirectoryView>(linked ? 'alerts' : 'machines')
  const [alertFilter, setAlertFilter] = useState(linked ? 'linked' : 'current')
  const [expandedAlert, setExpandedAlert] = useState(linked)
  const [focus, setFocus] = useState<DirectoryTarget | null>(null)
  const [alertSearch, setAlertSearch] = useState('')
  const [systemView, setSystemView] = useState(false)
  const [taskSearch, setTaskSearch] = useState('')
  const [taskFilter, setTaskFilter] = useState('')
  const [releaseSearch, setReleaseSearch] = useState('')
  const [serviceSearch, setServiceSearch] = useState('')
  const [filters, setFilters] = useState<ProfileFilters>({})
  const machines = query.data ?? []
  const scoped = machines.filter((machine) => profileMatches(machine.profile, filters))
  const focusedMachine = machines.find((machine) => machine.id === focus?.hub)
  function changeView(next: DirectoryView) {
    setFocus(null)
    setView(next)
  }
  const filtered = scoped.filter((m) => [...profileTerms(m), m.id, m.display_name, m.hostname, ...m.workloads.map((item) => item.display_name),
    ...(m.discovery_issues ?? []).map((issue) => issue.service_id)]
    .some((value) => value?.toLowerCase().includes(search.toLowerCase().trim())))
  const current = filtered.find((item) => item.id === selectedId) ?? filtered[0]
  return (
    <div className="control-page machines">
      <header className="page-heading">
        <div><h1>机器运维</h1><p>查看机器资源和告警，核对服务与任务的运行状态。</p></div>
        <div className="machine-actions">
          <MachineEnrollment wallet={wallet} machines={machines}
            select={(id) => { changeView('machines'); setFilters({}); setSelectedId(id); setSearch('') }} />
          <Button variant="outline" onClick={() => void query.refetch()} disabled={query.isFetching}>
            <RefreshCw className={query.isFetching ? 'h-4 w-4 animate-spin' : 'h-4 w-4'} />刷新机器
          </Button>
        </div>
      </header>
      {query.error && <div role="alert" className="inline-error">无法更新机器信息，已暂停操作。{query.error.message}</div>}
      {query.isLoading && <div className="surface-section empty-state">正在读取机器清单…</div>}
      {query.isSuccess && !machines.length &&
        <div className="surface-section empty-state"><Server /><div>
          <strong>当前钱包暂无已授权的机器</strong>
          <span>接入管理员可以添加机器。已有机器请联系管理员授权当前钱包。</span>
        </div></div>}
      {!!machines.length && !focus && <MachineFilters machines={machines} value={filters} change={setFilters} />}
      {!!machines.length && <ServiceViews machines={scoped} stale={query.isError} view={view} select={changeView} />}
      {!!machines.length && view !== 'machines' && (focus ? <>
        <div className="service-return">
          <Button variant="outline" size="sm" onClick={() => setFocus(null)}><ArrowLeft size={15} />{view === 'alerts' ? '返回告警' : view === 'tasks' ? '返回任务' : view === 'releases' ? '返回发布' : '返回列表'}</Button>
          <strong>{focus.name}</strong><span>／</span>{focusedMachine?.display_name ?? focus.hub}
        </div>
        {focus.alertId && focusedMachine?.alerts && !query.isError
          && !focusedMachine.alerts.some((alert) => alert.id === focus.alertId)
          && <div role="status" className="machine-notice">该项已移出当前告警列表，请核对最新观测。</div>}
        {focusedMachine
          ? focus.systemTask ? <SystemTasks machines={[focusedMachine]} focus={focus.systemTask} wallet={wallet} stale={query.isError} />
            : <MachineDetail key={JSON.stringify([focus.hub, focus.instance])}
              machine={focusedMachine} wallet={wallet} stale={query.isError} focus={focus.instance ? focus : undefined} />
          : <div role="status" className="machine-warning">该机器已从授权列表移除，请返回列表。</div>}
      </> : view === 'alerts'
        ? <AlertDirectory wallet={wallet} linked={linked} filter={alertFilter} onFilter={setAlertFilter}
            expanded={expandedAlert} onExpand={setExpandedAlert} machines={scoped} stale={query.isError} search={alertSearch} onSearch={setAlertSearch} select={setFocus} />
        : view === 'tasks'
          ? <>
            <div className="task-tabs" role="group" aria-label="任务视图">
              <Button size="sm" variant={systemView ? 'ghost' : 'outline'} aria-pressed={!systemView}
                onClick={() => setSystemView(false)}>任务执行</Button>
              <Button size="sm" variant={systemView ? 'outline' : 'ghost'} aria-pressed={systemView}
                onClick={() => setSystemView(true)}>系统计划 · {scoped.reduce((n, m) => n + (m.system_tasks?.length ?? 0), 0)}</Button>
              {!systemView && <NewTask key={wallet} wallet={wallet} machines={scoped} stale={query.isError} />}
            </div>
            {systemView ? <SystemTasks machines={scoped} wallet={wallet} stale={query.isError} />
              : <TaskDirectory wallet={wallet} machines={scoped} stale={query.isError} search={taskSearch} onSearch={setTaskSearch}
              filter={taskFilter} onFilter={setTaskFilter} select={setFocus} />}
          </>
          : view === 'releases'
            ? <ReleaseDirectory machines={scoped} stale={query.isError} search={releaseSearch} onSearch={setReleaseSearch} select={setFocus} />
            : <ServiceDirectory machines={scoped} stale={query.isError} view={view}
                search={serviceSearch} onSearch={setServiceSearch} select={setFocus} />)}
      {!!machines.length && view === 'machines' && <div className="machine-layout">
        <aside className="surface-section machine-list" aria-label="机器列表">
          <div className="section-heading"><h2>机器</h2><span>{query.isError ? '状态未知' : scoped.filter((m) => m.status === 'online').length + ' / ' + scoped.length + ' 在线'}</span></div>
          <div className="machine-search"><Input aria-label="查找机器、服务或任务" placeholder="机器、IP、服务或任务" value={search} onChange={(event) => setSearch(event.target.value)} /></div>
          {filtered.map((m) => <button key={m.id} aria-pressed={current?.id === m.id} onClick={() => setSelectedId(m.id)}>
            <Server className="h-4 w-4" />
            <div><strong>{m.display_name ?? m.id}</strong>{m.display_name && m.display_name !== m.id && <p>{m.id}</p>}<p>{query.isError ? '连接未知' : connection[m.status]} · {m.workloads.filter((item) => item.workload_type === 'service' && item.management !== 'candidate').length} 个服务 · {m.workloads.filter((item) => item.workload_type === 'task').length} 个任务</p>
              {m.profile?.group && <p>{[m.profile.group, m.profile.region].filter(Boolean).join(' · ')}</p>}
              {m.workloads.some((item) => item.management === 'candidate') && <p className="machine-permissions">
                {m.workloads.filter((item) => item.management === 'candidate').length} 个待纳管
              </p>}
              {!query.isError && !!m.alerts?.length && <p className="machine-alert-count">{m.alerts.length} 条当前告警</p>}
              {(query.isError || m.inventory_stale || !m.alerts) && !!m.discovery_issues?.length && <p className="machine-issue-count">{m.discovery_issues.length} 个发现异常{(query.isError || m.inventory_stale) && '（历史）'}</p>}
            </div>
            <ChevronRight className="h-4 w-4" />
          </button>)}
          {!current && <div className="empty-state">没有匹配的机器</div>}
        </aside>
        {current && <MachineDetail key={current.id} machine={current} wallet={wallet} stale={query.isError}
          onProfileSaved={(profile) => {
            setSelectedId(current.id)
            setSearch('')
            if (!profileMatches(profile, filters)) setFilters({})
          }}
          onRenamed={() => { setSelectedId(current.id); setSearch('') }} />}
      </div>}
    </div>
  )
}
