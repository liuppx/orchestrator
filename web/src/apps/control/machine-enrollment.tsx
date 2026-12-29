import { useEffect, useRef, useState } from 'react'
import { Check, Copy, Eye, EyeOff, Plus, X } from 'lucide-react'

import { Button } from '../../components/ui/button'
import { Input } from '../../components/ui/input'
import { issueEnrollment, revokeEnrollment, useEnrollments } from '../../platform/agents/machines'
import type { Enrollment, Machine, PendingEnrollment } from '../../platform/agents/machines'

function CopyButton({ text, title }: { text: string; title: string }) {
  const [result, setResult] = useState('')
  return <Button size="sm" variant="outline" type="button" onClick={async () => {
    try {
      await navigator.clipboard.writeText(text)
      setResult('已复制')
    } catch {
      setResult('请手动复制')
    }
    window.setTimeout(() => setResult(''), 2600)
  }}>
    {result === '已复制' ? <Check size={14} /> : <Copy size={14} />}
    {result || title}
  </Button>
}

function Instructions({ ticket, machine, cancel, busy }: {
  ticket: Enrollment
  machine?: Machine
  cancel: () => void
  busy: boolean
}) {
  const [show, setShow] = useState(false)
  const [now, setNow] = useState(() => Date.now())
  const [foreground, setForeground] = useState(false)
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 1000)
    return () => clearInterval(timer)
  }, [])
  const seconds = Math.ceil((Date.parse(ticket.expires_at) - now) / 1000)
  const command = './scripts/install_machine_hub.sh ' + (foreground ? '--foreground ' : '') + "'" + ticket.backend_url + "' " + ticket.hub_id
  if (machine) return <div role="status" className="enroll-result">
    <strong>{machine.status === 'online' ? '已收到首次心跳' : machine.last_seen_at ? '机器已接入，当前离线' : '已兑换，正在等待首次心跳'}</strong>
    <p>{machine.hostname || machine.id} · 接入码已失效。{!machine.last_seen_at && '若等待时间过长，请检查 Hub 进程和出站网络。'}</p>
  </div>
  if (seconds <= 0) return <p role="status">接入码已过期。请先查看机器列表，未接入时可重新生成。</p>
  return <>
    <section>
      <strong>1　运行安装命令</strong>
      <p>在服务器解压已验证的 Hub 包，以专用普通账号进入安装目录。Linux 常驻模式需要用户级 systemd 和 linger。</p>
      <label className="enroll-mode"><input type="checkbox" checked={foreground} onChange={(e) => setForeground(e.target.checked)} />前台运行（适合本地验证）</label>
      <code>{command}</code>
      <CopyButton text={command} title="复制命令" />
    </section>
    <section>
      <strong>2　按终端提示粘贴接入码</strong>
      <p>接入码只在本次窗口可见。关闭后可撤销并重新生成。</p>
      <div className="enroll-row">
        <code>{show ? ticket.code : '•••• •••• •••• ••••'}</code>
        <Button variant="ghost" size="sm" aria-label={show ? '隐藏接入码' : '显示接入码'} onClick={() => setShow(!show)}>
          {show ? <EyeOff size={16} /> : <Eye size={16} />}
        </Button>
      </div>
      <div className="enroll-row">
        <CopyButton text={ticket.code} title="复制接入码" />
        <span>{Math.floor(seconds / 60)} 分 {String(seconds % 60).padStart(2, '0')} 秒后过期</span>
      </div>
    </section>
    <div className="enroll-row">
      <span role="status">等待 Hub 接入…</span>
      <Button variant="danger" size="sm" disabled={busy} onClick={cancel}>撤销接入码</Button>
    </div>
  </>
}

function AddMachine({ machines, pending, refresh, close, configured }: {
  machines: Machine[]
  pending: PendingEnrollment[]
  refresh: () => void
  close: (id?: string) => void
  configured: boolean
}) {
  const ref = useRef<HTMLDialogElement>(null)
  const [id, setId] = useState('')
  const [ticket, setTicket] = useState<Enrollment | null>(null)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const machine = ticket ? machines.find((m) => m.id === ticket.hub_id) : undefined
  useEffect(() => {
    const dialog = ref.current
    dialog?.showModal()
    return () => dialog?.close()
  }, [])
  async function submit(revoke?: PendingEnrollment) {
    setBusy(true)
    setError('')
    try {
      if (revoke) {
        await revokeEnrollment(revoke.enrollment_id)
        setId(revoke.hub_id)
        setTicket(null)
      } else {
        setTicket(await issueEnrollment(id))
      }
    } catch (e) {
      setError(e instanceof Error ? e.message : '操作失败，请检查网络后刷新。')
    } finally {
      refresh()
      setBusy(false)
    }
  }
  return <dialog className="machine-confirm enroll" aria-labelledby="enroll-title" ref={ref}
    onCancel={(e) => { e.preventDefault(); if (!busy) close() }}>
    <header className="enroll-row">
      <h2 id="enroll-title">{ticket ? '接入 ' + ticket.hub_id : '添加机器'}</h2>
      <Button aria-label="关闭" size="sm" variant="ghost" disabled={busy} onClick={() => close()}><X size={16} /></Button>
    </header>
    {!ticket ? <>
      <form onSubmit={(e) => { e.preventDefault(); void submit() }}>
        <label htmlFor="hub-name">机器 ID</label>
        <Input id="hub-name" placeholder="prod-server-01" maxLength={64} required pattern="[a-z0-9][a-z0-9.\-]{0,63}"
          title="以小写字母或数字开头，仅使用小写字母、数字、点和短横线" disabled={busy} value={id} onChange={(e) => setId(e.target.value)} />
        <p>以小写字母或数字开头，可包含点和短横线。每台服务器一个唯一 ID，首次接入只采集主机信息。</p>
        {!configured && <p role="alert">请先在中心配置可访问的 HUB_PUBLIC_BASE_URL。</p>}
        <Button type="submit" disabled={!configured || !id || busy}>生成接入码</Button>
      </form>
      {pending.length > 0 && <section>
        <strong>待接入</strong>
        {pending.map((i) => <div className="enroll-row" key={i.enrollment_id}>
          <span>{i.hub_id} · {new Date(i.expires_at).toLocaleTimeString('zh-CN')} 到期</span>
          <Button size="sm" variant="outline" disabled={busy} onClick={() => void submit(i)}>撤销接入码</Button>
        </div>)}
      </section>}
    </> : <Instructions ticket={ticket} machine={machine} busy={busy} cancel={() => void submit(ticket)} />}
    {error && !machine && <p role="alert">{error}</p>}
    {ticket && <footer><Button disabled={busy} variant={machine ? 'default' : 'outline'} onClick={() => close(machine?.id)}>
      {machine ? '查看机器' : '关闭'}
    </Button></footer>}
  </dialog>
}

export function MachineEnrollment({ machines, wallet, select }: {
  machines: Machine[]; wallet: string | null; select: (id: string) => void
}) {
  const query = useEnrollments(wallet)
  const [open, setOpen] = useState(false)
  const access = query.data
  if (!access?.allowed) return null
  return <>
    <Button onClick={() => { setOpen(true); void query.refetch() }}><Plus size={16} />添加机器{access.pending.length > 0 && ' · ' + access.pending.length + ' 待接入'}</Button>
    {open && <AddMachine machines={machines} pending={access.pending} configured={!!access.backend_url}
      refresh={() => void query.refetch()} close={(id) => { setOpen(false); if (id) select(id) }} />}
  </>
}
