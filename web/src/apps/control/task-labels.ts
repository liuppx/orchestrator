import type { TaskReport, Workload } from '../../platform/agents/machines'
import { observed } from './machine-labels'

export const taskStatus = { queued: '排队中', cancelled: '已取消', unknown: '结果未知', succeeded: '成功', failed: '失败', needs_attention: '需关注', skipped: '跳过', running: '执行中' }
export const diagnosis = {
  upstream_fetch_failed: '连续三次拉取 upstream/main 失败。请检查远端仓库的可用性与读取权限。',
  nonzero_exit: '进程异常退出。请核对本次执行的本机回执。',
  verification_blocked: '有检查项未通过，请核对本次维护报告。',
  unresolved: '部分异常尚未确认原因，请核对各项目的独立执行结果。',
}
export function duration(seconds: number) {
  if (seconds < 60) return Number(seconds.toFixed(2)) + ' 秒'
  return Math.floor(seconds / 60) + ' 分 ' + Math.floor(seconds % 60) + ' 秒'
}

export const time = new Intl.DateTimeFormat('zh-CN', {
  month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit', second: '2-digit', hour12: false,
})

export function nextSlot(item: Workload, stale: boolean) {
  if (stale) return '等待更新'
  if (!item.schedule) return item.cron_observation ? '计划待核实' : '仅手动'
  if (item.observed_state !== 'running') return observed(item)
  const at = Date.parse(item.next_run_at ?? '')
  return Number.isFinite(at) ? time.format(at) : '暂无法推算'
}

export function reportTime(report: TaskReport) {
  return 'started_at' in report && report.started_at ? report.started_at : report.updated_at
}
