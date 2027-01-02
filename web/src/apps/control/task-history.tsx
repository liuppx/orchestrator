import { useState } from 'react'
import { ChevronDown } from 'lucide-react'
import { useTaskReports } from '../../platform/agents/machines'
import type { TaskReport, Workload } from '../../platform/agents/machines'
import { diagnosis, duration, reportTime, taskStatus } from './task-labels'

const date = new Intl.DateTimeFormat('zh-CN', {
  year: 'numeric', month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit', second: '2-digit', hour12: false,
})

function Report({ report }: { report: TaskReport }) {
  const failed = report.status === 'failed' || report.status === 'needs_attention'
  return <div className="cron-result">
    <span className={failed ? 'machine-failure' : undefined}>{taskStatus[report.status]}</span>
    {'trigger' in report && <span>{report.trigger === 'manual' ? '手动' : '计划执行'}</span>}
    {'error_code' in report && report.error_code && <span>错误码 {report.error_code}</span>}
    {report.duration_seconds != null && <span>耗时 {duration(report.duration_seconds)}</span>}
    {report.exit_code != null && <span>退出码 {report.exit_code}</span>}
    {'blocked_count' in report && !!report.blocked_count && <span>{report.blocked_count} 项受阻</span>}
    {'unresolved_count' in report && !!report.unresolved_count && <span>{report.unresolved_count} 项原因待查</span>}
    {'diagnosis' in report && report.diagnosis && <div>{diagnosis[report.diagnosis]}</div>}
  </div>
}

export function TaskHistory({ wallet, hub, item }: { wallet: string | null; hub: string; item: Workload }) {
  const [expanded, setExpanded] = useState(false)
  const query = useTaskReports(wallet, hub, item, expanded)
  const latest = item.cron_observation?.report ?? item.latest_run
  return <div className="cron-history">
    {latest ? <>
      <p>{item.cron_observation ? '最近报告' : '最近执行'} · {date.format(new Date(reportTime(latest)))}</p>
      <Report report={latest} />
    </> : <p>尚无可核实的当前报告</p>}
    <button type="button" aria-expanded={expanded} aria-label={item.display_name + '执行历史'}
      onClick={() => setExpanded(!expanded)}>
      <ChevronDown size={14} aria-hidden />{expanded ? '收起历史' : '执行历史'}
    </button>
    {expanded && <div className="cron-runs" aria-live="polite">
      {query.isError ? <p className="machine-failure">执行历史加载失败，请刷新重试。</p>
        : query.isPending ? <p>正在读取报告…</p>
          : !query.data.length ? <p>未收到该任务的执行报告。</p>
            : <>
              <p>最近 {query.data.length} 条记录 · 本地时间</p>
              <ol>
                {query.data.map((report, index) => <li key={'run_id' in report ? report.run_id : report.updated_at + index}>
                  <time dateTime={reportTime(report)}>{date.format(new Date(reportTime(report)))}</time>
                  <Report report={report} />
                </li>)}
              </ol>
            </>}
    </div>}
  </div>
}
