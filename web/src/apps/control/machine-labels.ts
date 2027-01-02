import type { MachineEvent, Workload } from '../../platform/agents/machines'

const operationNames = {
  adopt_service: '纳管', unmanage_service: '解除纳管',
  inspect_instance: '健康检查', start_instance: '启动', stop_instance: '停止', restart_instance: '重启',
  deploy_instance: '部署', run_instance_once: '立即运行', schedule: '定时执行',
  get_instance_logs: '查看日志', diagnose_instance: '诊断',
}
export const connection: Record<string, string> = { online: '在线', offline: '离线', pending: '待连接' }
export function actionName(action: MachineEvent['operation'], item?: Workload) {
  if (item?.workload_type === 'task' && action === 'start_instance') return '启用计划'
  if (item?.workload_type === 'task' && action === 'stop_instance') return '暂停计划'
  return operationNames[action] ?? action
}

export function sourceLabel(item: Workload) {
  if (item.service_source === 'release') return '活动版本目录'
  if (item.service_unit) return (item.service_source === 'systemd-user' ? '用户级' : '系统级') + ' systemd · ' + item.service_unit
  return '本机清单'
}

export function permissions(item: Workload) {
  return item.permitted_actions?.map((action) => operationNames[action]).join('、') || '只读监控'
}

export function observed(item: Workload) {
  if (item.cron_observation) return item.schedule ? '已读取计划' : '计划待核实'
  if (item.observed_state === 'error') return '启动或运行失败'
  if (item.service_unit) {
    switch (item.observed_state) {
      case 'running': return item.probe === 'http' ? 'HTTP 就绪' : '运行中'
      case 'stopped': return '已停止'
      case 'starting': return '启动中'
      case 'busy': return '状态切换中'
      case 'degraded': return '运行中 · 未就绪'
    }
  }
  if (item.observed_state === 'not_installed') return '未安装'
  if (item.observed_state === 'degraded') return item.probe === 'http' ? '未就绪' : '待检查'
  if (item.workload_type === 'task') {
    if (!item.schedule) return '手动'
    return item.observed_state === 'running' ? '已启用' : item.observed_state === 'stopped' ? '已暂停' : '状态未知'
  }
  if (item.observed_state === 'running') return item.probe === 'http' ? 'HTTP 就绪' : '端口可达'
  if (item.observed_state === 'stopped') return '端口未通'
  return '未探测'
}
