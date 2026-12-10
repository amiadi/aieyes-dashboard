import { useState, type ReactNode } from 'react'
import { Bot, ChevronDown, ChevronRight, CornerDownRight, Monitor } from 'lucide-react'
import { useLatestSnapshot } from '@/hooks/useMetricsStore'
import { useModelFocus } from '@/hooks/useModelFocus'
import { buildClientTree, flattenAgents, type AgentNode, type ClientMachine } from '@/lib/agents'
import { formatCompactTokens, formatTtft } from '@/lib/format'
import { PanelNotice } from './PanelNotice'

/**
 * The session proxy's clients as a hierarchy: each client machine (address,
 * hostname, OS, how many agents), its agents, and under each agent the
 * sub-agents it started, with the same load figures as the sessions table.
 * Hostname, OS and agent names are what the clients sent in the `X-AIEyes-*`
 * headers; whatever was not sent reads "unknown", never a guess.
 */
export function ClientAgentsPanel() {
  const snapshot = useLatestSnapshot()
  const { model } = useModelFocus()
  const [activeOnly, setActiveOnly] = useState(true)
  const [collapsed, setCollapsed] = useState<ReadonlySet<string>>(new Set())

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

  const machines = buildClientTree(report, { model, activeOnly })
  const toggle = (key: string) =>
    setCollapsed((prev) => {
      const next = new Set(prev)
      if (next.has(key)) next.delete(key)
      else next.add(key)
      return next
    })
  const agents = machines.reduce((t, m) => t + m.agentCount, 0)
  const subAgents = machines.reduce((t, m) => t + m.subAgentCount, 0)

  return (
    <div className="h-full min-h-0 flex flex-col gap-2 text-xs">
      <div className="shrink-0 flex items-center gap-3 text-[10px] uppercase tracking-wider text-zinc-400">
        <label className="flex items-center gap-1 cursor-pointer">
          <input
            type="checkbox"
            checked={activeOnly}
            onChange={(e) => setActiveOnly(e.target.checked)}
          />
          Active only
        </label>
        <span className="ml-auto normal-case tracking-normal text-zinc-500">
          {model ? `Model: ${model}` : 'All models'} · {plural(machines.length, 'machine')} ·{' '}
          {plural(agents, 'agent')} · {plural(subAgents, 'sub-agent')}
        </span>
      </div>
      {machines.length === 0 ? (
        <PanelNotice>{activeOnly ? 'No active clients.' : 'No clients yet.'}</PanelNotice>
      ) : (
        <div className="flex-1 min-h-0 overflow-auto flex flex-col gap-2 pr-0.5">
          {machines.map((m) => (
            <MachineCard
              key={m.ip}
              machine={m}
              open={!collapsed.has(m.ip)}
              collapsed={collapsed}
              onToggle={toggle}
            />
          ))}
        </div>
      )}
    </div>
  )
}

function MachineCard({
  machine,
  open,
  collapsed,
  onToggle,
}: {
  machine: ClientMachine
  open: boolean
  collapsed: ReadonlySet<string>
  onToggle: (key: string) => void
}) {
  const rows = flattenAgents(machine.agents, collapsed)
  const Chevron = open ? ChevronDown : ChevronRight
  return (
    <section
      aria-label={`Client ${machine.ip}`}
      className={`shrink-0 rounded-md border border-white/[0.06] bg-white/[0.015] ${machine.active ? '' : 'opacity-60'}`}
    >
      <button
        type="button"
        aria-expanded={open}
        onClick={() => onToggle(machine.ip)}
        className="w-full flex flex-wrap items-center gap-x-3 gap-y-1 px-2.5 py-2 text-left hover:bg-white/[0.02]"
      >
        <Chevron className="size-3.5 shrink-0 text-zinc-500" aria-hidden />
        <StatusDot active={machine.active} />
        <Monitor className="size-3.5 shrink-0 text-zinc-400" aria-hidden />
        <span className="font-mono text-[13px] text-zinc-100">{machine.ip}</span>
        <Field label="Host" title={machine.hostnames.join(', ')}>
          {machine.hostname ?? <Unknown />}
          {machine.hostnameFromDns && (
            <span className="text-[10px] text-zinc-500" title="From reverse DNS on the address">
              {' '}
              (DNS)
            </span>
          )}
          {machine.hostnames.length > 1 && (
            <span className="text-zinc-500"> +{machine.hostnames.length - 1}</span>
          )}
        </Field>
        <Field label="OS">{machine.os ?? <Unknown />}</Field>
        {machine.clients.length > 0 && (
          <Field label="Client" title={machine.clients.join(', ')}>
            {machine.clients.join(', ')}
          </Field>
        )}
        <span className="flex items-center gap-1.5">
          <Chip>{plural(machine.agentCount, 'agent')}</Chip>
          {machine.subAgentCount > 0 && (
            <Chip tone="violet">{plural(machine.subAgentCount, 'sub-agent')}</Chip>
          )}
          {machine.hasUnnamed && <Chip tone="muted">+ unnamed traffic</Chip>}
        </span>
        <span className="ml-auto flex items-center gap-3 tabular-nums text-zinc-300">
          <span>
            <span className="text-zinc-500">In flight </span>
            {machine.total.in_flight}
          </span>
          <span>
            <span className="text-zinc-500">Tok/s </span>
            {machine.total.tokens_per_s.toFixed(1)}
          </span>
        </span>
      </button>
      {open && (
        <table className="w-full table-fixed tabular-nums border-t border-white/[0.05]">
          {/* Fixed widths, so every machine's columns line up with the next. */}
          <colgroup>
            <col className="w-[24%]" />
            <col className="w-[9%]" />
            <col className="w-[7%]" />
            <col className="w-[7%]" />
            <col className="w-[8%]" />
            <col className="w-[8%]" />
            <col className="w-[8%]" />
            <col className="w-[6%]" />
            <col />
          </colgroup>
          <thead className="text-[10px] uppercase tracking-wider text-zinc-500">
            <tr>
              <th className="text-left font-normal py-1 pl-2.5">Agent</th>
              <th className="text-left font-normal">Sub-agents</th>
              <th className="text-right font-normal">In flight</th>
              <th className="text-right font-normal">Tok/s</th>
              <th className="text-right font-normal">TTFT</th>
              <th className="text-right font-normal">Requests</th>
              <th className="text-right font-normal">Generated</th>
              <th className="text-right font-normal">Errors</th>
              <th className="text-left font-normal pl-3 pr-2.5">Models</th>
            </tr>
          </thead>
          <tbody>
            {rows.map(({ node, depth }) => (
              <AgentRow
                key={node.key}
                node={node}
                depth={depth}
                open={!collapsed.has(node.key)}
                onToggle={onToggle}
              />
            ))}
          </tbody>
        </table>
      )}
    </section>
  )
}

function AgentRow({
  node,
  depth,
  open,
  onToggle,
}: {
  node: AgentNode
  depth: number
  open: boolean
  onToggle: (key: string) => void
}) {
  const s = node.session
  const Chevron = open ? ChevronDown : ChevronRight
  const models = s ? s.models.map((m) => m.model).join(', ') : ''
  return (
    <tr
      className={`border-t border-white/[0.04] ${node.active ? 'text-zinc-200' : 'text-zinc-500'}`}
    >
      <td className="py-1 pl-2.5">
        <span className="flex items-center gap-1 min-w-0" style={{ paddingLeft: depth * 18 }}>
          {node.children.length > 0 ? (
            <button
              type="button"
              aria-label={`${open ? 'Collapse' : 'Expand'} ${node.id ?? 'unnamed'}`}
              aria-expanded={open}
              onClick={() => onToggle(node.key)}
              className="text-zinc-500 hover:text-zinc-200"
            >
              <Chevron className="size-3" aria-hidden />
            </button>
          ) : (
            <span className="inline-block w-3" />
          )}
          {depth > 0 ? (
            <CornerDownRight className="size-3 shrink-0 text-violet-400/70" aria-hidden />
          ) : (
            <Bot className="size-3 shrink-0 text-zinc-400" aria-hidden />
          )}
          {node.id === null ? (
            <span
              className="italic text-zinc-500"
              title="Requests without an X-AIEyes-Agent-Id header"
            >
              Unnamed (no agent header)
            </span>
          ) : (
            <span className="truncate" title={node.id}>
              {node.id}
            </span>
          )}
          {s?.client && (
            <span className="shrink-0 text-[10px] text-zinc-500" title="Client program">
              {s.client}
            </span>
          )}
          {node.id !== null && !s && (
            <span className="text-[10px] text-zinc-500" title="Named as a parent only">
              (no own requests)
            </span>
          )}
        </span>
      </td>
      <td>
        {node.children.length > 0 ? (
          <Chip tone="violet">Yes · {node.children.length}</Chip>
        ) : (
          <span className="text-zinc-600">No</span>
        )}
      </td>
      <td className="text-right">{s ? s.in_flight : '--'}</td>
      <td className="text-right">{s ? s.tokens_per_s.toFixed(1) : '--'}</td>
      <td className="text-right">
        {s?.mean_ttft_ms == null ? '--' : `${formatTtft(s.mean_ttft_ms)} ms`}
      </td>
      <td className="text-right">{s ? formatCompactTokens(s.requests) : '--'}</td>
      <td className="text-right">
        {s ? formatCompactTokens(s.completion_tokens) : '--'}
        {s?.estimated ? '*' : ''}
      </td>
      <td className={`text-right ${s && s.errors > 0 ? 'text-red-400' : ''}`}>
        {s ? s.errors : '--'}
      </td>
      <td className="pl-3 pr-2.5 truncate" title={models}>
        {models}
      </td>
    </tr>
  )
}

function Field({
  label,
  title,
  children,
}: {
  label: string
  title?: string
  children: ReactNode
}) {
  return (
    <span className="text-zinc-300" title={title}>
      <span className="text-[10px] uppercase tracking-wider text-zinc-500">{label} </span>
      {children}
    </span>
  )
}

function Unknown() {
  return <span className="italic text-zinc-500">unknown</span>
}

function StatusDot({ active }: { active: boolean }) {
  return (
    <span
      aria-label={active ? 'active' : 'idle'}
      className={`size-1.5 shrink-0 rounded-full ${active ? 'bg-emerald-400' : 'bg-zinc-600'}`}
    />
  )
}

function Chip({
  children,
  tone = 'plain',
}: {
  children: ReactNode
  tone?: 'plain' | 'violet' | 'muted'
}) {
  const tones = {
    plain: 'bg-white/[0.06] text-zinc-200',
    violet: 'bg-violet-500/15 text-violet-300',
    muted: 'bg-white/[0.03] text-zinc-500',
  }
  return (
    <span className={`inline-block rounded px-1.5 py-px text-[10px] ${tones[tone]}`}>
      {children}
    </span>
  )
}

function plural(n: number, word: string): string {
  return `${n} ${word}${n === 1 ? '' : 's'}`
}
