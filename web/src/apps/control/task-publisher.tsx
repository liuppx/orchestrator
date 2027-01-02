import { useEffect, useRef, useState } from 'react'
import { Plus } from 'lucide-react'
import { Button } from '../../components/ui/button'
import { Input } from '../../components/ui/input'
import { Select } from '../../components/ui/select'
import { usePublishTask } from '../../platform/agents/machines'
import type { Machine, TaskTemplate, TaskPublication, Workload } from '../../platform/agents/machines'
import type { InstanceSchedule } from '../../platform/core/types'
import { scheduleLabel } from '../../platform/core/schedule'

type Scope = { wallet: string | null; machines: Machine[]; stale: boolean }
type Target = { hub: string; template: TaskTemplate; prior?: TaskPublication }

function available(m: Machine) {
  return m.can_publish_tasks && m.operations_enabled && m.status === 'online' && !m.inventory_stale
}

function unused(m: Machine) {
  return m.task_templates?.filter((t) => !m.task_publications?.some((p) => p.template_id === t.id)) ?? []
}

function TaskEditor({ wallet, machines, stale, initial, close }: Scope & {
  initial: Target; close: () => void
}) {
  const dialog = useRef<HTMLDialogElement>(null)
  const publish = usePublishTask(wallet)
  // Keep the selected fingerprint and revision fixed across six-second inventory refreshes.
  const [{ hub, template, prior }, setTarget] = useState(initial)
  const [name, setName] = useState(prior?.name ?? template.name)
  const [timeout, setTimeoutSeconds] = useState(String(Math.min(template.timeout_seconds, prior?.timeout_seconds ?? 300)))
  const [kind, setKind] = useState<string>(prior?.schedule?.kind ?? 'manual')
  const [seconds, setSeconds] = useState(String(prior?.schedule?.seconds ?? 3600))
  const [cron, setCron] = useState(prior?.schedule?.expr ?? '0 9 * * *')
  const [timezone, setTimezone] = useState(prior?.schedule?.timezone ?? 'Asia/Shanghai')
  const [review, setReview] = useState(false)
  const machine = machines.find((m) => m.id === hub)
  const current = machine?.task_publications?.find((p) => p.template_id === template.id)
  const item = machine?.workloads.find((w) => w.instance_id === 'published.' + template.id)
  const changed = stale || !wallet || !machine || !available(machine)
    || !machine.task_templates?.some((t) => t.id === template.id && t.fingerprint === template.fingerprint)
    || current?.revision !== prior?.revision || current?.status !== prior?.status
    || (item && (item.stale || item.observed_state !== 'stopped' || item.task_revision !== prior?.revision))
  const schedule: InstanceSchedule | null = kind === 'manual' ? null : kind === 'interval'
    ? { kind: 'interval', seconds: Number(seconds), expr: null, timezone: null }
    : { kind: 'cron', expr: cron.trim(), timezone: timezone.trim(), seconds: null }
  const invalid = !name.trim() || (kind === 'cron' && (cron.trim().split(/\s+/).length !== 5 || !timezone.trim()))
  const blocked = !!changed || invalid || publish.isPending
  useEffect(() => {
    const element = dialog.current
    element?.showModal()
    return () => element?.close()
  }, [])
  function choose(m: Machine, t: TaskTemplate) {
    setTarget({ hub: m.id, template: t })
    setName(t.name)
    setTimeoutSeconds(String(Math.min(t.timeout_seconds, 300)))
  }
  function confirm() {
    if (blocked || !review) return
    publish.mutate({ hub, template: template.id, body: {
      expected_revision: prior?.revision ?? 0, fingerprint: template.fingerprint,
      name: name.trim(), schedule, timeout_seconds: Number(timeout),
    } }, { onSuccess: close })
  }
  return <dialog ref={dialog} className="machine-confirm task-editor" aria-labelledby="task-editor-title"
    onCancel={(e) => { if (publish.isPending) e.preventDefault(); else close() }}>
    <h2 id="task-editor-title">{review ? '确认发布任务' : prior ? '编辑任务' : '新建任务'}</h2>
    <form onSubmit={(e) => { e.preventDefault(); if (!blocked) setReview(true) }}>
      {prior?.status === 'authorization_changed' && <p className="machine-warning">脚本授权已变化。请与机器管理员核对新指纹后再发布。</p>}
      {review ? <dl>
        <dt>任务</dt><dd>{name.trim()} · v{(prior?.revision ?? 0) + 1}</dd>
        <dt>机器</dt><dd>{machine?.display_name} · {hub}</dd>
        <dt>授权脚本</dt><dd>{template.name} · {template.id}</dd>
        <dt>指纹</dt><dd><code>{template.fingerprint}</code></dd>
        <dt>触发方式</dt><dd>{schedule ? scheduleLabel(schedule) : '仅手动'}</dd>
        <dt>超时</dt><dd>{timeout} 秒</dd>
      </dl> : <fieldset disabled={!!changed}>
        {prior ? <p className="task-span">{machine?.display_name} · {hub} ／ {template.name} · {template.id} ／ v{prior.revision}</p>
          : <>
            <label className="task-span">目标机器
              <Select value={hub} onChange={(e) => {
                const m = machines.find((m) => m.id === e.target.value)
                if (m && unused(m).length) choose(m, unused(m)[0])
              }}>
                {machines.filter((m) => m.can_publish_tasks).map((m) =>
                  <option key={m.id} value={m.id} disabled={!available(m) || !unused(m).length}>
                    {m.display_name ?? m.id} · {m.id}{m.inventory_stale ? '（清单过期）' : !unused(m).length ? '（无可用脚本）' : ''}
                  </option>)}
              </Select>
            </label>
            <label className="task-span">授权脚本
              <Select value={template.id} onChange={(e) => {
                const t = machine && unused(machine).find((t) => t.id === e.target.value)
                if (machine && t) choose(machine, t)
              }}>
                {machine && unused(machine).map((t) => <option key={t.id} value={t.id}>{t.name} · {t.id}</option>)}
              </Select>
            </label>
          </>}
        <label className="task-span">任务名称<Input required value={name} maxLength={128} onChange={(e) => setName(e.target.value)} /></label>
        <label>触发方式
          <Select value={kind} onChange={(e) => setKind(e.target.value)}>
            <option value="manual">仅手动</option><option value="interval">固定间隔</option><option value="cron">Cron 定时</option>
          </Select>
        </label>
        <label>超时秒数（最多 {template.timeout_seconds}）
          <Input required type="number" min={1} max={template.timeout_seconds} value={timeout} onChange={(e) => setTimeoutSeconds(e.target.value)} />
        </label>
        {kind === 'interval' && <label className="task-span">间隔秒数（60 至 31536000）
          <Input required type="number" min={60} max={31536000} value={seconds} onChange={(e) => setSeconds(e.target.value)} />
        </label>}
        {kind === 'cron' && <>
          <label>Cron（分 时 日 月 周）<Input required value={cron} maxLength={128} onChange={(e) => setCron(e.target.value)} /></label>
          <label>IANA 时区<Input required value={timezone} maxLength={64} onChange={(e) => setTimezone(e.target.value)} /></label>
        </>}
      </fieldset>}
      <p className="task-help">{schedule ? '发布后计划保持暂停。同步完成后，在任务详情中单独启用。' : '发布后仅允许手动执行，保存时不会运行脚本。'}</p>
      {changed ? <p role="alert">机器状态、任务版本或授权已变化，请关闭后重新核对。</p>
        : publish.error ? <p role="alert">{publish.error.message}</p>
        : invalid && <p role="alert">请填写任务名称，并检查 Cron 的五个字段和时区。</p>}
      <footer>
        <Button type="button" variant="outline" disabled={publish.isPending} onClick={close}>取消</Button>
        {review && <Button type="button" variant="outline" disabled={publish.isPending} onClick={() => { publish.reset(); setReview(false) }}>返回修改</Button>}
        {review ? <Button type="button" key="publish" disabled={blocked} onClick={confirm}>{publish.isPending ? '发布中…' : '确认发布'}</Button>
          : <Button type="submit" key="review" disabled={blocked}>核对配置</Button>}
      </footer>
    </form>
  </dialog>
}

export function NewTask({ machines, wallet, stale }: Scope) {
  const [target, setTarget] = useState<Target>()
  const first = machines.find((m) => available(m) && unused(m).length)
  if (!machines.some((m) => m.can_publish_tasks)) return null
  return <>
    <Button size="sm" className="new-task" disabled={!first || stale}
      onClick={() => first && setTarget({ hub: first.id, template: unused(first)[0] })}>
      <Plus size={15} />新建任务
    </Button>
    {target && <TaskEditor wallet={wallet} machines={machines} stale={stale} initial={target} close={() => setTarget(undefined)} />}
  </>
}

export function PublicationStatus({ machines, wallet, stale }: Scope) {
  const [target, setTarget] = useState<Target>()
  const operators = machines.filter((m) => m.can_publish_tasks)
  const pending = operators.flatMap((m) => (m.task_publications ?? []).filter((p) => p.status !== 'applied').map((p) => ({ m, p })))
  if (!operators.length) return null
  return <>
    {!pending.length && !stale && !operators.some((m) => available(m) && unused(m).length) &&
      <p className="system-note">{operators.some((m) => available(m) && m.task_templates?.length)
        ? '当前可用脚本均已发布。可在任务详情中编辑已暂停的任务。'
        : '暂无可用的授权脚本。请检查 Hub 连接及运维清单中的 [[task_templates]]。'}</p>}
    {pending.map(({ m, p }) => {
      const template = m.task_templates?.find((t) => t.id === p.template_id)
      const changed = p.status === 'authorization_changed'
      return <div key={m.id + '/' + p.template_id} role="status" className={'task-status ' + (changed ? 'machine-warning' : 'machine-notice')}>
        <span>{m.display_name ?? m.id} · {p.name} v{p.revision}　{stale || m.inventory_stale ? '等待机器更新清单' : !changed
          ? '已发布，等待 Hub 同步' : template ? '脚本授权已变化，请核对后重新发布' : '脚本授权缺失，请检查 Hub 清单和脚本权限'}</span>
        {changed && template && <Button size="sm" variant="outline" disabled={stale || !available(m)}
          onClick={() => setTarget({ hub: m.id, template, prior: p })}>重新发布</Button>}
      </div>
    })}
    {target && <TaskEditor wallet={wallet} machines={machines} stale={stale} initial={target} close={() => setTarget(undefined)} />}
  </>
}

export function EditTask({ machine, wallet, item, disabled }: {
  machine: Machine; wallet: string | null; item: Workload; disabled: boolean
}) {
  const [target, setTarget] = useState<Target>()
  const prior = machine.task_publications?.find((p) => 'published.' + p.template_id === item.instance_id)
  const template = machine.task_templates?.find((t) => t.id === prior?.template_id)
  if (!machine.can_publish_tasks || !prior) return null
  const active = item.observed_state === 'running'
  return <div className="edit-task">
    <span>{prior.status === 'applied' ? '已应用' : prior.status === 'pending' ? '等待同步' : '授权已变化'} v{prior.revision} · 超时 {prior.timeout_seconds} 秒{active && ' · 暂停计划后可编辑'}</span>
    <Button size="sm" variant="outline" disabled={disabled || active || !template || prior.status !== 'applied'}
      onClick={() => template && setTarget({ hub: machine.id, template, prior })}>编辑任务</Button>
    {target && <TaskEditor wallet={wallet} machines={[machine]} stale={disabled} initial={target} close={() => setTarget(undefined)} />}
  </div>
}
