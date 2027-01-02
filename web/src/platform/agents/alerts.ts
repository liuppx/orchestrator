import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { api } from '../core/api'
import type { MachineAlert } from './machines'

export type Incident = {
  id: string
  hub_id: string
  alert: MachineAlert
  opened_at: string
  last_seen_at: string
  occurrences: number
  acknowledged_at: string | null
  silenced_until: string | null
  silenced: boolean
  unverified: boolean
  monitoring_ended: boolean
  resolved_at: string | null
  revision: number
  delivery_status: 'pending' | 'failed' | 'sent' | 'cancelled' | null
  delivery_event: 'opened' | 'reminder' | 'resolved' | null
}

export function linkedIncident(search = window.location.search) {
  const id = new URLSearchParams(search).get('incident')
  return id && /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/.test(id) ? id : undefined
}

export function useAlerts(wallet: string | null, linked?: string) {
  return useQuery({
    queryKey: ['machine-alerts', wallet, linked],
    queryFn: () => api<{ items: Incident[]; webhook_enabled: boolean }>(
      '/api/v1/public/machine/alerts' + (linked ? '?incident_id=' + encodeURIComponent(linked) : '')),
    enabled: Boolean(wallet),
    refetchInterval: 6000,
    retry: false,
  })
}

export function useAlertAction(wallet: string | null) {
  const cache = useQueryClient()
  return useMutation({
    mutationFn: ({ incident, action, hours }: {
      incident: Incident; action: 'acknowledge' | 'silence' | 'unsilence'; hours?: number
    }) => api('/api/v1/public/machines/' + encodeURIComponent(incident.hub_id) + '/alerts/' +
      encodeURIComponent(incident.id) + '/actions', {
      method: 'POST', body: JSON.stringify({ action, hours, expected_revision: incident.revision }),
    }),
    retry: false,
    onSettled: () => cache.invalidateQueries({ queryKey: ['machine-alerts', wallet] }),
  })
}
