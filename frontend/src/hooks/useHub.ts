import { createContext, useContext, useEffect, useMemo, useRef, useState } from 'react'
import type { ConnectionStatus } from './useMetrics'
import type { HostReport, HubMessage } from '@/types/hub'
import type { MetricsSnapshot } from '@/types/metrics'

/**
 * What the hub stream says right now. `enabled` is null until the instance has
 * answered whether it is a hub, false on an instance that is not one.
 */
export interface HubState {
  enabled: boolean | null
  message: HubMessage | null
  status: ConnectionStatus
  /** Ask for the host list again, after adding or removing a host. */
  refresh: () => void
}

export const NOT_A_HUB: HubState = {
  enabled: false,
  message: null,
  status: 'disconnected',
  refresh: () => {},
}

/** Exported for `HubProvider`; read it through `useHub`. */
export const HubContext = createContext<HubState>(NOT_A_HUB)

export function useHub(): HubState {
  return useContext(HubContext)
}

/** The feed a dashboard page renders: one host's snapshots and link state. */
export interface MetricsFeed {
  metrics: MetricsSnapshot | null
  connectionStatus: ConnectionStatus
  isStale: boolean
}

/**
 * One watched host as a dashboard feed. The hub repeats a host's last snapshot
 * on every tick, stale or not, so only a snapshot with a new timestamp is
 * passed on — a page must not chart the same moment twice.
 */
export function useHostFeed(hostId: string): MetricsFeed & { host: HostReport | null } {
  const { message, status } = useHub()
  const host = message?.hosts.find((h) => h.id === hostId) ?? null
  const [metrics, setMetrics] = useState<MetricsSnapshot | null>(null)
  const lastTimestamp = useRef<number | null>(null)

  const snapshot = host?.snapshot ?? null
  useEffect(() => {
    if (!snapshot || snapshot.timestamp_ms === lastTimestamp.current) return
    lastTimestamp.current = snapshot.timestamp_ms
    setMetrics(snapshot)
  }, [snapshot])

  return useMemo(() => {
    const linked = status === 'connected'
    return {
      host,
      metrics,
      connectionStatus: !linked
        ? status
        : host?.status === 'online' || host?.status === 'stale'
          ? 'connected'
          : 'reconnecting',
      isStale: linked && host?.status === 'stale',
    }
  }, [host, metrics, status])
}
