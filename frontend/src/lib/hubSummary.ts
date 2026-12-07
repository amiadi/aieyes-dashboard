import type { HostReport } from '@/types/hub'
import type { EngineSnapshot, EngineType, MetricsSnapshot } from '@/types/metrics'

/** One engine on a host card. */
export interface EngineLine {
  engineType: EngineType
  endpoint: string
  running: boolean
  /** The model it serves, or every model an on-demand engine has loaded. */
  models: string[]
}

/** What a host card shows, read off the host's latest snapshot. */
export interface HostSummary {
  gpuCount: number
  /** Mean utilization over the GPUs that report one; null when none does. */
  gpuUtilPercent: number | null
  gpuMemoryUsedBytes: number | null
  gpuMemoryTotalBytes: number | null
  cpuPercent: number | null
  engines: EngineLine[]
  /** Null when the host runs no session proxy. */
  sessions: {
    active: number
    inFlight: number
    tokensPerS: number
    heaviest: { clientIp: string; inFlight: number; tokensPerS: number } | null
  } | null
}

/** The models an engine is serving now, by name. */
export function engineModels(engine: EngineSnapshot): string[] {
  if (engine.loaded_models) return engine.loaded_models.map((m) => m.name)
  return engine.model ? [engine.model.name] : []
}

export function summarizeSnapshot(snapshot: MetricsSnapshot | null): HostSummary | null {
  if (!snapshot) return null
  const gpus = snapshot.gpus ?? (snapshot.gpu?.name ? [snapshot.gpu] : [])
  const utils = gpus.map((g) => g.utilization_percent).filter((u): u is number => u !== null)
  const used = gpus
    .map((g) => g.memory_used_bytes)
    .filter((b): b is number => typeof b === 'number')
  const total = gpus
    .map((g) => g.memory_total_bytes)
    .filter((b): b is number => typeof b === 'number')

  const clients = snapshot.sessions?.clients ?? []
  const active = clients.filter((c) => c.active)
  const heaviest = active[0] ?? null

  return {
    gpuCount: gpus.length,
    gpuUtilPercent: utils.length ? utils.reduce((a, b) => a + b, 0) / utils.length : null,
    gpuMemoryUsedBytes: used.length ? used.reduce((a, b) => a + b, 0) : null,
    gpuMemoryTotalBytes: total.length ? total.reduce((a, b) => a + b, 0) : null,
    cpuPercent: snapshot.cpu?.aggregate_percent ?? null,
    engines: (snapshot.engines ?? []).map((engine) => ({
      engineType: engine.engine_type,
      endpoint: engine.endpoint,
      running: engine.status.type === 'Running',
      models: engineModels(engine),
    })),
    sessions: snapshot.sessions
      ? {
          active: active.length,
          inFlight: clients.reduce((t, c) => t + c.in_flight, 0),
          tokensPerS: clients.reduce((t, c) => t + c.tokens_per_s, 0),
          heaviest: heaviest && {
            clientIp: heaviest.client_ip,
            inFlight: heaviest.in_flight,
            tokensPerS: heaviest.tokens_per_s,
          },
        }
      : null,
  }
}

/** Totals across every host, for the overview's top line. */
export interface HubTotals {
  hosts: number
  online: number
  gpus: number
  runningEngines: number
  activeSessions: number
  inFlight: number
  tokensPerS: number
}

export function hubTotals(hosts: HostReport[]): HubTotals {
  const totals: HubTotals = {
    hosts: hosts.length,
    online: 0,
    gpus: 0,
    runningEngines: 0,
    activeSessions: 0,
    inFlight: 0,
    tokensPerS: 0,
  }
  for (const host of hosts) {
    if (host.status === 'online') totals.online++
    const summary = summarizeSnapshot(host.snapshot)
    if (!summary) continue
    totals.gpus += summary.gpuCount
    totals.runningEngines += summary.engines.filter((e) => e.running).length
    totals.activeSessions += summary.sessions?.active ?? 0
    totals.inFlight += summary.sessions?.inFlight ?? 0
    totals.tokensPerS += summary.sessions?.tokensPerS ?? 0
  }
  return totals
}
