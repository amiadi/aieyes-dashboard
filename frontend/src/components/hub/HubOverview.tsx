import { useEffect, useState, type FormEvent } from 'react'
import { AppHeader } from '@/components/AppHeader'
import { useHub } from '@/hooks/useHub'
import { addHost, removeHost } from '@/lib/hub'
import { hubTotals, summarizeSnapshot, type HostSummary } from '@/lib/hubSummary'
import { selectHost } from '@/lib/hostRoute'
import { engineDisplayName, formatAge, formatGiB } from '@/lib/format'
import type { HostReport } from '@/types/hub'
import { HostBar } from './HostBar'
import { HOST_STATUS } from './hostStatus'

/**
 * A hub's front page: every watched host on one screen — link state, GPUs,
 * engines and the models they serve, and the sessions loading them — with a
 * way into each host's own dashboard, and the host list's add and remove.
 */
export function HubOverview() {
  const { message, status } = useHub()
  const hosts = message?.hosts ?? []
  const totals = hubTotals(hosts)
  const now = useNow()

  return (
    <div className="h-dvh flex flex-col bg-[#08080a] overflow-hidden">
      <AppHeader status={status} isStale={false} />
      <HostBar active={null} />
      <main className="flex-1 min-h-0 overflow-y-auto p-3 lg:p-4 flex flex-col gap-3">
        <section
          aria-label="All hosts"
          className="grid grid-cols-2 sm:grid-cols-4 lg:grid-cols-7 gap-2 text-xs"
        >
          <Total label="Hosts online" value={`${totals.online}/${totals.hosts}`} />
          <Total label="GPUs" value={String(totals.gpus)} />
          <Total label="Engines running" value={String(totals.runningEngines)} />
          <Total label="Active sessions" value={String(totals.activeSessions)} />
          <Total label="Requests in flight" value={String(totals.inFlight)} />
          <Total label="Tokens/s (proxied)" value={totals.tokensPerS.toFixed(1)} />
          <AddHost />
        </section>

        {message === null ? (
          <p className="text-sm text-zinc-500">Connecting to the hub…</p>
        ) : hosts.length === 0 ? (
          <p className="text-sm text-zinc-500">
            No hosts yet. Add one with its agent’s address, e.g. http://10.0.0.5:3333.
          </p>
        ) : (
          <section
            aria-label="Hosts"
            className="grid gap-3 grid-cols-1 md:grid-cols-2 2xl:grid-cols-3"
          >
            {hosts.map((host) => (
              <HostCard key={host.id} host={host} now={now} />
            ))}
          </section>
        )}
      </main>
    </div>
  )
}

/** The time, moved on every second, for "seen 12s ago". */
function useNow(): number {
  const [now, setNow] = useState(() => Date.now())
  useEffect(() => {
    const id = setInterval(() => setNow(Date.now()), 1000)
    return () => clearInterval(id)
  }, [])
  return now
}

function Total({ label, value }: { label: string; value: string }) {
  return (
    <div className="rounded border border-white/[0.06] bg-white/[0.02] px-3 py-2">
      <div className="text-[10px] uppercase tracking-wider text-zinc-500">{label}</div>
      <div className="text-lg text-zinc-100 tabular-nums">{value}</div>
    </div>
  )
}

function HostCard({ host, now }: { host: HostReport; now: number }) {
  const summary = summarizeSnapshot(host.snapshot)
  const status = HOST_STATUS[host.status]
  const [removeError, setRemoveError] = useState<string | null>(null)

  async function remove() {
    setRemoveError(null)
    try {
      await removeHost(host.id)
    } catch (err) {
      setRemoveError(err instanceof Error ? err.message : String(err))
    }
  }

  return (
    <article
      aria-label={host.name}
      className="rounded border border-white/[0.06] bg-white/[0.02] p-3 flex flex-col gap-2 text-xs text-zinc-300"
    >
      <header className="flex items-center gap-2">
        <span aria-hidden="true" className={`h-2 w-2 rounded-full ${status.dot}`} />
        <button
          type="button"
          onClick={() => selectHost(host.id)}
          className="text-sm font-semibold text-zinc-100 hover:text-[#76B900] truncate"
        >
          {host.name}
        </button>
        <span className="text-zinc-500 truncate">{host.url}</span>
        <span className="ml-auto shrink-0 text-zinc-400">
          {status.label}
          {host.last_seen_ms !== null && host.status !== 'online' && (
            <> · {formatAge(host.last_seen_ms, now)} ago</>
          )}
        </span>
        {!host.pinned && (
          <button
            type="button"
            aria-label={`Remove ${host.name}`}
            title="Stop watching this host"
            onClick={() => void remove()}
            className="shrink-0 text-zinc-500 hover:text-red-400 px-1"
          >
            ×
          </button>
        )}
      </header>
      {host.error && (
        <p className="text-red-400/80 truncate" title={host.error}>
          {host.error}
        </p>
      )}
      {removeError && <p className="text-red-400">{removeError}</p>}
      {summary ? <HostFigures summary={summary} /> : <p className="text-zinc-500">No data yet.</p>}
    </article>
  )
}

function HostFigures({ summary }: { summary: HostSummary }) {
  const memory =
    summary.gpuMemoryUsedBytes !== null && summary.gpuMemoryTotalBytes !== null
      ? `${formatGiB(summary.gpuMemoryUsedBytes)} / ${formatGiB(summary.gpuMemoryTotalBytes)}`
      : '--'
  return (
    <>
      <dl className="grid grid-cols-4 gap-2">
        <Figure label="GPUs" value={String(summary.gpuCount)} />
        <Figure
          label="GPU util"
          value={summary.gpuUtilPercent === null ? '--' : `${summary.gpuUtilPercent.toFixed(0)}%`}
        />
        <Figure label="GPU memory" value={memory} />
        <Figure
          label="CPU"
          value={summary.cpuPercent === null ? '--' : `${summary.cpuPercent.toFixed(0)}%`}
        />
      </dl>
      <div>
        <div className="text-[10px] uppercase tracking-wider text-zinc-500 mb-1">Engines</div>
        {summary.engines.length === 0 ? (
          <p className="text-zinc-500">No inference engine running.</p>
        ) : (
          <ul className="flex flex-col gap-0.5">
            {summary.engines.map((engine) => (
              <li key={engine.endpoint} className="flex gap-2 min-w-0">
                <span className={engine.running ? 'text-[#76B900]' : 'text-zinc-500'}>
                  {engineDisplayName(engine.engineType)}
                </span>
                <span className="truncate text-zinc-300" title={engine.models.join(', ')}>
                  {engine.models.length ? engine.models.join(', ') : 'no model loaded'}
                </span>
              </li>
            ))}
          </ul>
        )}
      </div>
      <div>
        <div className="text-[10px] uppercase tracking-wider text-zinc-500 mb-1">Sessions</div>
        {summary.sessions === null ? (
          <p className="text-zinc-500">No session proxy on this host.</p>
        ) : (
          <p className="tabular-nums">
            {summary.sessions.active} active · {summary.sessions.inFlight} in flight ·{' '}
            {summary.sessions.tokensPerS.toFixed(1)} tok/s
            {summary.sessions.heaviest && (
              <span className="text-zinc-500">
                {' '}
                · heaviest {summary.sessions.heaviest.clientIp} (
                {summary.sessions.heaviest.tokensPerS.toFixed(1)} tok/s)
              </span>
            )}
          </p>
        )}
      </div>
    </>
  )
}

function Figure({ label, value }: { label: string; value: string }) {
  return (
    <div>
      <dt className="text-[10px] uppercase tracking-wider text-zinc-500">{label}</dt>
      <dd className="text-zinc-100 tabular-nums">{value}</dd>
    </div>
  )
}

function AddHost() {
  const [open, setOpen] = useState(false)
  const [name, setName] = useState('')
  const [url, setUrl] = useState('')
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)

  async function submit(event: FormEvent) {
    event.preventDefault()
    setBusy(true)
    setError(null)
    try {
      await addHost(name, url)
      setName('')
      setUrl('')
      setOpen(false)
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err))
    } finally {
      setBusy(false)
    }
  }

  if (!open) {
    return (
      <button
        type="button"
        onClick={() => setOpen(true)}
        className="rounded border border-dashed border-white/[0.12] px-3 py-2 text-zinc-400 hover:text-zinc-100"
      >
        + Add host
      </button>
    )
  }

  return (
    <form
      onSubmit={(event) => void submit(event)}
      className="col-span-2 sm:col-span-4 lg:col-span-7 flex flex-wrap items-center gap-2 rounded border border-white/[0.12] px-3 py-2"
    >
      <input
        aria-label="Host name"
        placeholder="Name (e.g. H200)"
        value={name}
        onChange={(e) => setName(e.target.value)}
        className="bg-transparent border border-white/[0.1] rounded px-2 py-1 text-zinc-100"
      />
      <input
        aria-label="Agent URL"
        placeholder="http://10.0.0.5:3333"
        value={url}
        onChange={(e) => setUrl(e.target.value)}
        className="bg-transparent border border-white/[0.1] rounded px-2 py-1 text-zinc-100 min-w-[16rem]"
      />
      <button
        type="submit"
        disabled={busy || !name.trim() || !url.trim()}
        className="rounded bg-[#76B900] px-3 py-1 text-black disabled:opacity-40"
      >
        Add
      </button>
      <button type="button" onClick={() => setOpen(false)} className="text-zinc-400 px-2">
        Cancel
      </button>
      {error && <span className="text-red-400">{error}</span>}
    </form>
  )
}
