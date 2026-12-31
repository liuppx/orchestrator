import { useState } from 'react'
import { ChevronDown } from 'lucide-react'
import { useCronReports } from '../../platform/agents/machines'
import type { CronReport, Workload } from '../../platform/agents/machines'

const status = { succeeded: '成功', failed: '失败', needs_attention: '需关注', skipped: '跳过', running: '执行中' }
const diagnosis = {
  upstream_fetch_failed: '连续三次拉取 upstream/main 失败。请检查远端仓库的可用性与读取权限。',
  nonzero_exit: '进程异常退出。请核对本次执行的本机回执。',
  verification_blocked: '有检查项未通过，请核对本次维护报告。',
  unresolved: '部分异常尚未确认原因，请核对各项目的独立执行结果。',
}
const date = new Intl.DateTimeFormat('zh-CN', {
  year: 'numeric', month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit', second: '2-digit', hour12: false,
})

function duration(seconds: number) {
  if (seconds < 60) return Number(seconds.toFixed(2)) + ' 秒'
  return Math.floor(seconds / 60) + ' 分 ' + Math.floor(seconds % 60) + ' 秒'
}

function Report({ report }: { report: CronReport }) {
  const failed = report.status === 'failed' || report.status === 'needs_attention'
  return <div className="cron-result">
    <span className={failed ? 'machine-failure' : undefined}>{status[report.status]}</span>
    {report.duration_seconds != null && <span>耗时 {duration(report.duration_seconds)}</span>}
    {report.exit_code != null && <span>退出码 {report.exit_code}</span>}
    {!!report.blocked_count && <span>{report.blocked_count} 项受阻</span>}
    {!!report.unresolved_count && <span>{report.unresolved_count} 项原因待查</span>}
    {report.diagnosis && <div>{diagnosis[report.diagnosis]}</div>}
  </div>
}

export function CronHistory({ wallet, hub, item }: { wallet: string | null; hub: string; item: Workload }) {
  const [expanded, setExpanded] = useState(false)
  const query = useCronReports(wallet, hub, item.instance_id, expanded)
  const latest = item.cron_observation?.report
  return <div className="cron-history">
    {latest ? <>
      <p>最近报告 · {date.format(new Date(latest.updated_at))}</p>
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
              <p>最近 {query.data.length} 条报告 · 按更新时间排序 · 本地时间</p>
              <ol>
                {query.data.map((report, index) => <li key={report.updated_at + index}>
                  <time dateTime={report.updated_at}>{date.format(new Date(report.updated_at))}</time>
                  <Report report={report} />
                </li>)}
              </ol>
            </>}
    </div>}
  </div>
}
