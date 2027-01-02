import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'

import { api } from '../core/api'
import type { InstanceSchedule } from '../core/types'

export type MachineOperation = 'start_instance' | 'stop_instance' | 'restart_instance' | 'inspect_instance' | 'deploy_instance' | 'run_instance_once' | 'get_instance_logs' | 'diagnose_instance' | 'adopt_service' | 'unmanage_service'

export type Workload = {
  instance_id: string
  display_name: string
  workload_type: 'service' | 'task'
  runtime_version: string | null
  deploy_version: string | null
  port: number | null
  management?: 'candidate' | 'managed'
  service_source?: 'release' | 'systemd-system' | 'systemd-user'
  service_unit?: string
  permitted_actions?: Array<'start_instance' | 'stop_instance' | 'restart_instance'>
  uptime_seconds?: number
  probe?: 'tcp' | 'http' | 'none'
  target_revision: string
  stale: boolean
  observed_state: string
  observed_at: string
  capabilities: MachineOperation[]
  schedule: InstanceSchedule | null
  next_run_at?: string | null
  task_revision?: number
  latest_run?: MachineTaskRun
  cron_observation?: { report?: CronReport }
}

export type CronReport = {
  status: 'succeeded' | 'failed' | 'needs_attention' | 'skipped' | 'running'
  updated_at: string
  exit_code?: number
  duration_seconds?: number
  blocked_count?: number
  unresolved_count?: number
  diagnosis?: 'upstream_fetch_failed' | 'nonzero_exit' | 'verification_blocked' | 'unresolved'
}

export type MachineTaskRun = {
  run_id: string
  trigger: 'manual' | 'schedule'
  status: 'queued' | 'running' | 'succeeded' | 'failed' | 'cancelled' | 'unknown'
  scheduled_for: string
  updated_at: string
  started_at?: string | null
  finished_at?: string | null
  exit_code?: number | null
  duration_seconds?: number
  error_code?: string | null
}

export type TaskReport = CronReport | MachineTaskRun

export function useTaskReports(wallet: string | null, hub: string, item: Workload, expanded: boolean) {
  const endpoint = item.cron_observation ? 'cron-reports' : 'task-runs'
  const instance = item.instance_id
  return useQuery({
    queryKey: ['machine-task-reports', wallet, hub, endpoint, instance],
    queryFn: () => api<TaskReport[]>('/api/v1/public/machines/' + encodeURIComponent(hub)
      + '/' + endpoint + '?instance_id=' + encodeURIComponent(instance)),
    enabled: Boolean(wallet && expanded),
    refetchInterval: expanded ? 6000 : false,
    retry: false,
  })
}

export type ResourcePoint = {
  sampled_at: string
  cpu_percent: number | null
  memory_percent: number | null
  disk_percent: number | null
}

export type MachineResources = Omit<ResourcePoint, 'sampled_at'> & {
  sampled_at: string | null
  memory_total_bytes: number | null
  memory_available_bytes: number | null
  disk_total_bytes: number | null
  disk_available_bytes: number | null
  load_1m: number | null
  uptime_seconds: number | null
}

export type DiscoveryIssue = {
  service_id: string
  reason: 'link_unavailable' | 'invalid_release' | 'release_untrusted' | 'scripts_untrusted'
    | 'launcher_untrusted' | 'install_pending' | 'unit_unavailable'
}

export type MachineAlert = {
  id: string
  code: string
  severity: 'warning' | 'critical'
  target_kind: 'machine' | 'service' | 'task' | 'discovery' | 'system_task'
  target_id: string
  target_name: string
  title: string
  detail: string
  observed_at: string | null
  value?: number
  threshold?: number
}

export type MachineProfile = {
  environment?: string
  group?: string
  region?: string
  provider?: string
  tags?: string[]
  public_ip?: string
  private_ip?: string
}

export type TaskTemplate = {
  id: string
  name: string
  timeout_seconds: number
  fingerprint: string
}

type TaskSettings = Omit<TaskTemplate, 'id'> & { schedule: InstanceSchedule | null }

export type TaskPublication = TaskSettings & {
  template_id: string
  revision: number
  status: 'pending' | 'applied' | 'authorization_changed'
}

export function usePublishTask(wallet: string | null) {
  const cache = useQueryClient()
  return useMutation({
    mutationFn: ({ hub, template, body }: { hub: string; template: string; body: TaskSettings & { expected_revision: number } }) =>
      api<Omit<TaskPublication, 'status'>>('/api/v1/public/machines/' + encodeURIComponent(hub) + '/task-publications/' + encodeURIComponent(template),
        { method: 'PUT', body: JSON.stringify(body) }),
    retry: false,
    onSettled: () => cache.invalidateQueries({ queryKey: ['machines', wallet] }),
  })
}

export type Machine = {
  can_publish_tasks?: boolean
  task_templates?: TaskTemplate[]
  task_publications?: TaskPublication[]
  profile?: MachineProfile
  profile_revision?: number
  can_edit_profile?: boolean
  id: string
  display_name?: string
  can_rename?: boolean
  can_manage_alerts?: boolean
  can_manage_system_tasks?: boolean
  system_tasks?: SystemTask[]
  task_discovery?: { sampled_at: string | null; fresh: boolean; sources: Array<{ source: SystemTask['source']; complete: boolean }> }
  status: string
  hostname: string | null
  operating_system: string | null
  architecture: string | null
  hub_version: string | null
  cpu_count: number | null
  last_seen_at: string | null
  protocol_version: string | null
  inventory_revision: number
  inventory_captured_at: string | null
  inventory_stale: boolean
  resources: MachineResources
  resources_stale: boolean
  operations_enabled: boolean
  workloads: Workload[]
  discovery_issues?: DiscoveryIssue[]
  alerts: MachineAlert[]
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

export type MachineCommandDetail = {
  command_id: string
  instance_id: string
  operation: MachineOperation
  status: string
  result: Record<string, unknown> | null
  error_code: string | null
  updated_at: string
}

export function useMachines(wallet: string | null) {
  return useQuery({
    queryKey: ['machines', wallet],
    queryFn: () => api<Machine[]>('/api/v1/public/machines'),
    enabled: Boolean(wallet),
    refetchInterval: 6000,
    refetchOnWindowFocus: 'always',
    retry: false,
  })
}

export function profileMatches(profile: MachineProfile | undefined, filters: Partial<Record<string, string>>) {
  return Object.entries(filters).every(([key, value]) => !value || (key === 'tags'
    ? profile?.tags?.includes(value) : profile?.[key as keyof MachineProfile] === value))
}

export function profileTerms(machine: Machine) {
  return Object.values(machine.profile ?? {}).flat() as string[]
}

export function useUpdateMachineProfile(wallet: string | null, id: string) {
  const cache = useQueryClient()
  return useMutation({
    mutationFn: (body: { expected_revision: number; profile: MachineProfile }) =>
      api<{ id: string; profile: MachineProfile; profile_revision: number }>(
        '/api/v1/public/machines/' + encodeURIComponent(id) + '/profile',
        { method: 'PUT', body: JSON.stringify(body) }),
    retry: false,
    onSettled: () => { void cache.invalidateQueries({ queryKey: ['machines', wallet] }) },
  })
}

export function useRenameMachine(wallet: string | null, id: string) {
  const cache = useQueryClient()
  return useMutation({
    mutationFn: (body: { display_name: string; expected_name: string }) =>
      api<{ id: string; display_name: string }>('/api/v1/public/machines/' + encodeURIComponent(id) + '/name',
        { method: 'PUT', body: JSON.stringify(body) }),
    retry: false,
    onSettled: () => Promise.all([
      cache.invalidateQueries({ queryKey: ['machines', wallet] }),
      cache.invalidateQueries({ queryKey: ['runtime', 'hubs'] }),
    ]),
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
  const resources = useQuery({
    queryKey: ['machine-resources', wallet, id],
    queryFn: () => api<ResourcePoint[]>(base + '/resources'),
    enabled: Boolean(wallet && id),
    refetchInterval: 30_000,
  })
  const dispatch = useMutation({
    mutationFn: (body: { operation: MachineOperation; target_instance_id: string; target_revision: string; request_id: string }) =>
      api<{ command_id: string }>(base + '/commands', { method: 'POST', body: JSON.stringify(body) }),
    retry: false,
    onSettled: () => Promise.all([
      cache.invalidateQueries({ queryKey: ['machine-history', wallet, id] }),
      cache.invalidateQueries({ queryKey: ['machines', wallet] }),
    ]),
  })
  return { history, resources, dispatch }
}

export function useMachineCommand(wallet: string | null, hub: string, commandId: string | undefined, enabled: boolean) {
  return useQuery({
    queryKey: ['machine-command', wallet, hub, commandId],
    queryFn: () => api<MachineCommandDetail>('/api/v1/public/machines/' + encodeURIComponent(hub)
      + '/commands/' + encodeURIComponent(commandId!)),
    enabled: Boolean(wallet && commandId && enabled),
    refetchInterval: (query) => {
      const command = query.state.data
      if (!command || !['pending', 'running'].includes(command.status)) return false
      const age = Date.now() - new Date(command.updated_at).getTime()
      const maxWait = command.status === 'pending' ? 60_000 : 20 * 60_000
      return age < maxWait ? 1000 : false
    },
    retry: false,
  })
}

export function isActive(event: MachineEvent) {
  return ['queued', 'pending', 'running'].includes(event.status)
}

export type PendingEnrollment = { enrollment_id: string; hub_id: string; expires_at: string }
export type Enrollment = PendingEnrollment & { code: string; backend_url: string }
type Invitations = { allowed: boolean; backend_url: string | null; pending: PendingEnrollment[] }

const enrollments = '/api/v1/public/machine/enrollments'

export function useEnrollments(wallet: string | null) {
  return useQuery({
    queryKey: ['machine-enrollments', wallet],
    queryFn: () => api<Invitations>(enrollments),
    enabled: Boolean(wallet),
    refetchInterval: (query) => query.state.data?.pending.length ? 5000 : false,
    retry: false,
  })
}

// Keep short-lived codes out of query/mutation caches and persistence.
export function issueEnrollment(id: string) {
  return api<Enrollment>(enrollments, { method: 'POST', body: JSON.stringify({ hub_id: id }) })
}

export function revokeEnrollment(id: string) {
  return api<{ revoked: true }>(enrollments + '/' + encodeURIComponent(id) + ':revoke', { method: 'POST', body: '{}' })
}

export type SystemTask = {
  id: string
  name: string
  source: 'cron' | 'user_cron' | 'systemd'
  expression?: string
  timezone?: string
  last_at?: string
  next_at?: string
  revision: string
  status: 'present' | 'missing' | 'unknown'
  managed: boolean
}

export function useSystemTaskChange(wallet: string | null) {
  const cache = useQueryClient()
  return useMutation({
    mutationFn: ({ hub, job }: { hub: string; job: SystemTask }) =>
      api('/api/v1/public/machines/' + encodeURIComponent(hub) + '/system-tasks/' + encodeURIComponent(job.id), {
        method: 'PUT',
        body: JSON.stringify({ action: job.managed ? 'unmanage' : 'adopt', expected_revision: job.revision }),
      }),
    retry: false,
    onSettled: () => cache.invalidateQueries({ queryKey: ['machines', wallet] }),
  })
}
