import type { SessionReport, SessionsReport } from '../types/metrics'
import { rankSessions } from './sessions'

/**
 * The session proxy's clients as a hierarchy: client machine → agent →
 * sub-agent.
 *
 * The backend reports a flat list of sessions, one per address and agent id
 * (ADR-0007); a client that sends `X-AIEyes-Parent-Agent-Id` names the agent it
 * belongs under. The tree is built here from those labels alone. Nothing is
 * inferred: a machine with no reported hostname has none, and traffic with no
 * agent id stays one unnamed row under its address.
 */

/** Load figures, summed over a set of sessions. */
export interface Load {
  in_flight: number
  requests: number
  errors: number
  prompt_tokens: number
  completion_tokens: number
  tokens_per_s: number
}

/** One agent, with the sub-agents it started. */
export interface AgentNode {
  /** Stable key within the report. */
  key: string
  /** The agent id; null for the address's traffic that named no agent. */
  id: string | null
  /** Its own figures. Null when it was only ever named as a parent, so the
   *  proxy saw no request of its own (or none for the chosen model). */
  session: SessionReport | null
  /** Its sub-agents, heaviest first. */
  children: AgentNode[]
  /** Its own load plus every descendant's. */
  total: Load
  active: boolean
}

/** One client machine: everything that came from one address. */
export interface ClientMachine {
  ip: string
  /** The most recently reported hostname, or null when none was sent. */
  hostname: string | null
  /** Every distinct hostname reported from this address. */
  hostnames: string[]
  /** `hostname` came from reverse DNS on the address, not from a client:
   *  set only when no client on it reported one. */
  hostnameFromDns: boolean
  /** The most recently reported OS, or null when none was sent. */
  os: string | null
  /** Every distinct client program seen from this address, by name. */
  clients: string[]
  /** Top-level agents first, by load; the unnamed traffic, if any, last. */
  agents: AgentNode[]
  /** Named agents that are not sub-agents. */
  agentCount: number
  /** Named agents under another agent, at any depth. */
  subAgentCount: number
  /** Requests that carried no agent id came from this address too. */
  hasUnnamed: boolean
  total: Load
  active: boolean
}

const ZERO: Load = {
  in_flight: 0,
  requests: 0,
  errors: 0,
  prompt_tokens: 0,
  completion_tokens: 0,
  tokens_per_s: 0,
}

function add(a: Load, b: Load): Load {
  return {
    in_flight: a.in_flight + b.in_flight,
    requests: a.requests + b.requests,
    errors: a.errors + b.errors,
    prompt_tokens: a.prompt_tokens + b.prompt_tokens,
    completion_tokens: a.completion_tokens + b.completion_tokens,
    tokens_per_s: a.tokens_per_s + b.tokens_per_s,
  }
}

function loadOf(s: SessionReport): Load {
  return {
    in_flight: s.in_flight,
    requests: s.requests,
    errors: s.errors,
    prompt_tokens: s.prompt_tokens,
    completion_tokens: s.completion_tokens,
    tokens_per_s: s.tokens_per_s,
  }
}

/** Heaviest first: most in flight, then fastest, then most generated. */
function byLoad(a: Load, b: Load): number {
  return (
    b.in_flight - a.in_flight ||
    b.tokens_per_s - a.tokens_per_s ||
    b.completion_tokens - a.completion_tokens
  )
}

/**
 * The report's clients grouped by machine, each machine's agents as a tree.
 * `model` narrows every figure to that model, as the sessions table does;
 * `activeOnly` keeps only machines with an active session (a machine shown
 * keeps all its agents, idle ones included, so its tree stays whole).
 */
export function buildClientTree(
  report: SessionsReport | null | undefined,
  options: { model?: string | null; activeOnly?: boolean } = {},
): ClientMachine[] {
  const { model = null, activeOnly = false } = options
  const byIp = new Map<string, SessionReport[]>()
  for (const s of rankSessions(report, { model })) {
    const list = byIp.get(s.client_ip) ?? []
    list.push(s)
    byIp.set(s.client_ip, list)
  }
  const machines = [...byIp].map(([ip, sessions]) => machine(ip, sessions))
  return machines
    .filter((m) => !activeOnly || m.active)
    .sort((a, b) => byLoad(a.total, b.total) || a.ip.localeCompare(b.ip))
}

function machine(ip: string, sessions: SessionReport[]): ClientMachine {
  const nodes = new Map<string, AgentNode>()
  const node = (id: string): AgentNode => {
    let n = nodes.get(id)
    if (!n) {
      n = { key: `${ip}/${id}`, id, session: null, children: [], total: ZERO, active: false }
      nodes.set(id, n)
    }
    return n
  }
  let unnamed: AgentNode | null = null
  for (const s of sessions) {
    if (s.agent_id) node(s.agent_id).session = s
    else
      unnamed = {
        key: `${ip}/`,
        id: null,
        session: s,
        children: [],
        total: ZERO,
        active: false,
      }
  }

  // Link each named agent under its parent. A parent with no session of its
  // own still gets a node, so its sub-agents are not orphaned; a chain that
  // loops back on itself is cut at the agent that would close the loop.
  const parentOf = new Map<string, string>()
  for (const s of sessions) {
    if (s.agent_id && s.parent_agent_id) parentOf.set(s.agent_id, s.parent_agent_id)
  }
  const loops = (id: string, parent: string): boolean => {
    const seen = new Set<string>()
    for (let p: string | undefined = parent; p !== undefined; p = parentOf.get(p)) {
      if (p === id) return true
      if (seen.has(p)) return false
      seen.add(p)
    }
    return false
  }
  const roots: AgentNode[] = []
  for (const id of [...nodes.keys()]) {
    const parent = parentOf.get(id)
    if (parent !== undefined && !loops(id, parent)) node(parent).children.push(node(id))
  }
  for (const [id, n] of nodes) {
    const parent = parentOf.get(id)
    if (parent === undefined || loops(id, parent)) roots.push(n)
  }

  const settle = (n: AgentNode): void => {
    n.children.forEach(settle)
    n.children.sort((a, b) => byLoad(a.total, b.total) || compareIds(a, b))
    n.total = n.children.reduce((t, c) => add(t, c.total), n.session ? loadOf(n.session) : ZERO)
    n.active = (n.session?.active ?? false) || n.children.some((c) => c.active)
  }
  roots.forEach(settle)
  roots.sort((a, b) => byLoad(a.total, b.total) || compareIds(a, b))
  if (unnamed) {
    settle(unnamed)
    roots.push(unnamed)
  }

  const reported = (pick: (s: SessionReport) => string | null | undefined) =>
    [...sessions]
      .filter((s) => pick(s))
      .sort((a, b) => b.last_seen_ms - a.last_seen_ms)
      .map((s) => pick(s) as string)
  const hostnames = reported((s) => s.hostname)
  const named = roots.filter((r) => r.id !== null)
  const countAll = (n: AgentNode): number => n.children.reduce((t, c) => t + 1 + countAll(c), 0)

  const dns = sessions.find((s) => s.resolved_hostname)?.resolved_hostname ?? null
  return {
    ip,
    hostname: hostnames[0] ?? dns,
    hostnameFromDns: hostnames.length === 0 && dns !== null,
    hostnames: [...new Set(hostnames)],
    os: reported((s) => s.os)[0] ?? null,
    clients: [...new Set(reported((s) => s.client))].sort(),
    agents: roots,
    agentCount: named.length,
    subAgentCount: named.reduce((t, r) => t + countAll(r), 0),
    hasUnnamed: unnamed !== null,
    total: roots.reduce((t, r) => add(t, r.total), ZERO),
    active: roots.some((r) => r.active),
  }
}

function compareIds(a: AgentNode, b: AgentNode): number {
  return (a.id ?? '').localeCompare(b.id ?? '')
}

/** Every node of a tree, depth first, with its depth. */
export function flattenAgents(
  agents: AgentNode[],
  collapsed: ReadonlySet<string> = new Set(),
): { node: AgentNode; depth: number }[] {
  const out: { node: AgentNode; depth: number }[] = []
  const walk = (n: AgentNode, depth: number) => {
    out.push({ node: n, depth })
    if (!collapsed.has(n.key)) for (const c of n.children) walk(c, depth + 1)
  }
  for (const a of agents) walk(a, 0)
  return out
}
