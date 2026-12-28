import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'

import { api } from '../core/api'
import type { InstanceSchedule } from '../core/types'

export type MachineOperation = 'start_instance' | 'stop_instance' | 'restart_instance' | 'inspect_instance' | 'deploy_instance' | 'run_instance_once'

export type Workload = {
  instance_id: string
  display_name: string
  workload_type: 'service' | 'task'
  runtime_version: string | null
  deploy_version: string | null
  port: number | null
  observed_state: string
  observed_at: string
  capabilities: MachineOperation[]
  schedule: InstanceSchedule | null
}

export type Machine = {
  id: string
  status: string
  hostname: string | null
  operating_system: string | null
  architecture: string | null
  hub_version: string | null
  cpu_count: number | null
  last_seen_at: string | null
  operations_enabled: boolean
  workloads: Workload[]
}

export type MachineEvent = {
  id: string
  instance_id: string
  operation: MachineOperation | 'schedule'
  status: string
  at: string
  error_code: string | null
  exit_code: number | null
}

export function useMachines(wallet: string | null) {
  return useQuery({
    queryKey: ['machines', wallet],
    queryFn: () => api<Machine[]>('/api/v1/public/machines'),
    enabled: Boolean(wallet),
    refetchInterval: 6000,
  })
}

export function useMachineOperations(wallet: string | null, id: string) {
  const cache = useQueryClient()
  const base = '/api/v1/public/machines/' + encodeURIComponent(id)
  const history = useQuery({
    queryKey: ['machine-history', wallet, id],
    queryFn: () => api<MachineEvent[]>(base + '/activity'),
    enabled: Boolean(wallet && id),
    refetchInterval: (query) => query.state.data?.some(isActive) ? 2000 : 6000,
  })
  const dispatch = useMutation({
    mutationFn: (body: { operation: MachineOperation; target_instance_id: string; request_id: string }) =>
      api<{ command_id: string }>(base + '/commands', { method: 'POST', body: JSON.stringify(body) }),
    retry: false,
    onSettled: () => cache.invalidateQueries({ queryKey: ['machine-history', wallet, id] }),
  })
  return { history, dispatch }
}

export function isActive(event: MachineEvent) {
  return ['queued', 'pending', 'running'].includes(event.status)
}
