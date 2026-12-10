import { useState } from 'react'
import { useLatestSnapshot } from '@/hooks/useMetricsStore'
import { useModelFocus } from '@/hooks/useModelFocus'
import { formatCompactTokens, formatTtft } from '@/lib/format'
import { rankSessions, sessionKey, type SessionSort } from '@/lib/sessions'
import { PanelNotice } from './PanelNotice'

const SORTS: { value: SessionSort; label: string }[] = [
  { value: 'in_flight', label: 'In flight' },
  { value: 'tokens_per_s', label: 'Tokens/s' },
  { value: 'completion_tokens', label: 'Tokens generated' },
  { value: 'requests', label: 'Requests' },
]

/**
 * Every client of the host's engines, by source address, heaviest first: what
 * each has in flight, how fast it is being served, and what it has used.
 * Sorted by the operator's choice of load figure; narrowed to one model when
 * the page's model switcher names one. The figures come from the agent's
 * session proxy, so a host without `--proxy` says so instead.
 */
export function ClientSessionsPanel() {
  const snapshot = useLatestSnapshot()
  const { model } = useModelFocus()
  const [sort, setSort] = useState<SessionSort>('in_flight')
  const [activeOnly, setActiveOnly] = useState(true)

  if (!snapshot) return <PanelNotice>Waiting for metrics</PanelNotice>
  const report = snapshot.sessions
  if (!report) {
    return (
      <PanelNotice>
        No session proxy on this host. Start the agent with --proxy LISTEN=UPSTREAM and point
        clients at it.
      </PanelNotice>
    )
  }

  const rows = rankSessions(report, { model, sort, activeOnly })
  const estimated = rows.some((r) => r.estimated)

  return (
    <div className="h-full min-h-0 flex flex-col gap-1.5 text-xs">
      <div className="shrink-0 flex items-center gap-3 text-[10px] uppercase tracking-wider text-zinc-400">
        <label className="flex items-center gap-1">
          Sort
          <select
            aria-label="Sort sessions by"
            value={sort}
            onChange={(e) => setSort(e.target.value as SessionSort)}
            className="bg-transparent normal-case tracking-normal text-zinc-200 focus:outline-none"
          >
            {SORTS.map((s) => (
              <option key={s.value} value={s.value} className="bg-[#0d0d10]">
                {s.label}
              </option>
            ))}
          </select>
        </label>
        <label className="flex items-center gap-1 cursor-pointer">
          <input
            type="checkbox"
            checked={activeOnly}
            onChange={(e) => setActiveOnly(e.target.checked)}
          />
          Active only
        </label>
        <span className="ml-auto normal-case tracking-normal text-zinc-500">
          {model ? `Model: ${model}` : 'All models'} · {rows.length} client
          {rows.length === 1 ? '' : 's'}
        </span>
      </div>
      {rows.length === 0 ? (
        <PanelNotice>{activeOnly ? 'No active sessions.' : 'No sessions yet.'}</PanelNotice>
      ) : (
        <div className="flex-1 min-h-0 overflow-auto">
          <table className="w-full tabular-nums">
            <thead className="sticky top-0 bg-[#0d0d10] text-[10px] uppercase tracking-wider text-zinc-500">
              <tr>
                <th className="text-left font-normal py-1">Client</th>
                <th className="text-right font-normal">In flight</th>
                <th className="text-right font-normal">Tok/s</th>
                <th className="text-right font-normal">TTFT</th>
                <th className="text-right font-normal">Requests</th>
                <th className="text-right font-normal">Prompt</th>
                <th className="text-right font-normal">Generated</th>
                <th className="text-right font-normal">Errors</th>
                <th className="text-left font-normal pl-3">Models</th>
              </tr>
            </thead>
            <tbody>
              {rows.map((row) => (
                <tr
                  key={sessionKey(row)}
                  className={`border-t border-white/[0.04] ${row.active ? 'text-zinc-200' : 'text-zinc-500'}`}
                >
                  <td className="py-1">
                    <span className="font-mono">{row.client_ip}</span>
                    {row.agent_id && (
                      <span className="ml-1.5 text-zinc-400" title="Agent (X-AIEyes-Agent-Id)">
                        · {row.agent_id}
                      </span>
                    )}
                  </td>
                  <td className="text-right">{row.in_flight}</td>
                  <td className="text-right">{row.tokens_per_s.toFixed(1)}</td>
                  <td className="text-right">
                    {row.mean_ttft_ms === null ? '--' : `${formatTtft(row.mean_ttft_ms)} ms`}
                  </td>
                  <td className="text-right">{formatCompactTokens(row.requests)}</td>
                  <td className="text-right">{formatCompactTokens(row.prompt_tokens)}</td>
                  <td className="text-right">
                    {formatCompactTokens(row.completion_tokens)}
                    {row.estimated ? '*' : ''}
                  </td>
                  <td className={`text-right ${row.errors > 0 ? 'text-red-400' : ''}`}>
                    {row.errors}
                  </td>
                  <td
                    className="pl-3 truncate max-w-[14rem]"
                    title={row.models.map((m) => m.model).join(', ')}
                  >
                    {row.models.map((m) => m.model).join(', ')}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
      {estimated && (
        <p className="shrink-0 text-[10px] text-zinc-500">
          * counted from the stream: the engine did not report usage for some requests.
        </p>
      )}
    </div>
  )
}
