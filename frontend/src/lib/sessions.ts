import type { SessionReport, SessionsReport } from '../types/metrics'

/** What the sessions view ranks clients by. */
export type SessionSort = 'in_flight' | 'tokens_per_s' | 'completion_tokens' | 'requests'

/**
 * The sessions to show: only those that used `model` (all when null), with
 * each one's figures narrowed to that model, sorted heaviest first by `sort`,
 * ties broken by tokens per second and then by address so the order is stable.
 */
export function rankSessions(
  report: SessionsReport | null | undefined,
  options: {
    model?: string | null
    sort?: SessionSort
    activeOnly?: boolean
  } = {},
): SessionReport[] {
  const { model = null, sort = 'in_flight', activeOnly = false } = options
  const clients = (report?.clients ?? [])
    .filter((c) => !activeOnly || c.active)
    .map((c) => (model === null ? c : narrow(c, model)))
    .filter((c): c is SessionReport => c !== null)
  return clients.sort(
    (a, b) =>
      b[sort] - a[sort] ||
      b.tokens_per_s - a.tokens_per_s ||
      a.client_ip.localeCompare(b.client_ip) ||
      (a.agent_id ?? '').localeCompare(b.agent_id ?? ''),
  )
}

/** A stable key for one session: its address, and its agent when it named one. */
export function sessionKey(session: SessionReport): string {
  return session.agent_id ? `${session.client_ip}\u0000${session.agent_id}` : session.client_ip
}

function narrow(client: SessionReport, model: string): SessionReport | null {
  const models = client.models.filter((m) => m.model === model)
  if (models.length === 0) return null
  const sum = (
    key:
      | 'in_flight'
      | 'requests'
      | 'errors'
      | 'prompt_tokens'
      | 'completion_tokens'
      | 'tokens_per_s',
  ) => models.reduce((total, m) => total + m[key], 0)
  const timed = models.filter((m) => m.mean_ttft_ms !== null)
  return {
    ...client,
    in_flight: sum('in_flight'),
    requests: sum('requests'),
    errors: sum('errors'),
    prompt_tokens: sum('prompt_tokens'),
    completion_tokens: sum('completion_tokens'),
    tokens_per_s: sum('tokens_per_s'),
    mean_ttft_ms:
      timed.length === 0
        ? null
        : timed.reduce((total, m) => total + (m.mean_ttft_ms ?? 0), 0) / timed.length,
    models,
  }
}

/** Every model any session used, sorted by name. */
export function sessionModels(report: SessionsReport | null | undefined): string[] {
  const names = new Set<string>()
  for (const c of report?.clients ?? []) for (const m of c.models) names.add(m.model)
  return [...names].sort()
}
