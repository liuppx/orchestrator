import { Cpu, HardDrive, MemoryStick } from 'lucide-react'

import type { MachineResources, ResourcePoint } from '../../platform/agents/machines'

const metrics = [
  { key: 'cpu_percent', label: 'CPU', icon: Cpu },
  { key: 'memory_percent', label: '内存', icon: MemoryStick },
  { key: 'disk_percent', label: '根分区', icon: HardDrive },
] as const

function capacity(available: number | null, total: number | null) {
  if (available == null || !total) return '容量未知'
  const gib = (bytes: number) => (bytes / 1024 ** 3).toFixed(1)
  return '可用 ' + gib(available) + ' / ' + gib(total) + ' GiB'
}

function uptime(seconds: number | null) {
  if (seconds == null) return null
  if (seconds < 60) return '运行不足 1 分钟'
  const days = Math.floor(seconds / 86400)
  const hours = Math.floor(seconds / 3600) % 24
  const minutes = Math.floor(seconds / 60) % 60
  return '已运行 ' + (days ? days + ' 天 ' + hours + ' 小时' : (hours ? hours + ' 小时 ' : '') + minutes + ' 分钟')
}

function Trend({ points, metric, label }: {
  points: ResourcePoint[]
  metric: typeof metrics[number]['key']
  label: string
}) {
  const minute = Math.floor(Date.now() / 60000)
  const values = new Map(points.map((p) => [Math.floor(Date.parse(p.sampled_at) / 60000), p[metric]]))
  // Leave gaps on disconnects. Never draw a zero for an absent measurement.
  return <svg className="machine-plot" role="img" aria-label={label + '近一小时使用率'} viewBox="0 0 240 32" preserveAspectRatio="none">
    <path d="M0 31.5 H240" stroke="var(--line)" />
    {Array.from({ length: 60 }, (_, i) => {
      const slot = minute - 59 + i
      const value = values.get(slot)
      if (value == null) return null
      const height = Math.max(1, value * 0.31)
      return <rect key={slot} x={4 * i} y={31 - height} width={3} height={height} rx="0.8" fill="currentColor">
        <title>{new Date(slot * 60000).toLocaleTimeString('zh-CN', { hour: '2-digit', minute: '2-digit' })} · {value.toFixed(1)}%</title>
      </rect>
    })}
  </svg>
}

export function ResourceStrip({ snapshot, points, stale, error }: {
  snapshot: MachineResources
  points: ResourcePoint[]
  stale: boolean
  error: boolean
}) {
  if (!snapshot?.sampled_at) return <p className="machine-telemetry-note">暂无主机资源采样</p>
  const details = {
    cpu_percent: snapshot.load_1m == null ? '负载未知' : '1 分钟负载 ' + snapshot.load_1m.toFixed(2),
    memory_percent: capacity(snapshot.memory_available_bytes, snapshot.memory_total_bytes),
    disk_percent: capacity(snapshot.disk_available_bytes, snapshot.disk_total_bytes),
  }
  const at = new Date(snapshot.sampled_at).toLocaleString('zh-CN', { hour12: false })
  return <section className={'machine-telemetry' + (stale ? ' is-stale' : '')} aria-label="主机资源">
    <div className="machine-counters">
      {metrics.map(({ key, label, icon: Icon }) => <div key={key}>
        <div className="machine-counter">
          <span><Icon size={15} aria-hidden />{label}</span>
          <strong>{snapshot[key] == null ? '—' : snapshot[key].toFixed(1) + '%'}</strong>
        </div>
        <Trend points={points} metric={key} label={label} />
        <p>{snapshot[key] == null && key === 'cpu_percent' && !stale ? '等待第二次采样' : details[key]}</p>
      </div>)}
    </div>
    <div className="machine-telemetry-note">
      <span>{error ? '趋势暂不可用' : '近 1 小时 · 每分钟一个采样点'}</span>
      <span>{[uptime(snapshot.uptime_seconds), (stale ? '历史快照 ' : '采样于 ') + at].filter(Boolean).join(' · ')}</span>
    </div>
  </section>
}
