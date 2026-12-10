import { describe, expect, it } from 'vitest'
import { buildClientTree, flattenAgents } from '../lib/agents'
import { client, sessionModel, sessions } from '../test/hubFixtures'
import type { SessionReport } from '../types/metrics'

function agent(
  ip: string,
  id: string | null,
  over: Partial<SessionReport> = {},
  load: { in_flight?: number; tokens_per_s?: number; model?: string } = {},
): SessionReport {
  return {
    ...client(ip, [
      sessionModel(load.model ?? 'llama3', {
        in_flight: load.in_flight ?? 0,
        tokens_per_s: load.tokens_per_s ?? 0,
      }),
    ]),
    agent_id: id,
    ...over,
  }
}

const HOST = { hostname: 'build-01', os: 'Ubuntu 24.04' }

describe('buildClientTree', () => {
  it('groups by machine, nests sub-agents under their parent and counts both', () => {
    const tree = buildClientTree(
      sessions([
        agent('10.0.0.5', 'planner', HOST, { in_flight: 1 }),
        agent('10.0.0.5', 'coder', { parent_agent_id: 'planner' }, { in_flight: 2 }),
        agent('10.0.0.5', 'tester', { parent_agent_id: 'coder' }),
        agent('10.0.0.5', 'solo'),
        agent('10.0.0.5', null),
        agent('10.0.0.6', null, {}, { in_flight: 1 }),
      ]),
    )
    expect(tree.map((m) => m.ip)).toEqual(['10.0.0.5', '10.0.0.6'])
    const [m] = tree
    expect(m.hostname).toBe('build-01')
    expect(m.os).toBe('Ubuntu 24.04')
    expect(m.agentCount).toBe(2)
    expect(m.subAgentCount).toBe(2)
    expect(m.hasUnnamed).toBe(true)
    expect(m.total.in_flight).toBe(3)

    const rows = flattenAgents(m.agents).map(({ node, depth }) => [node.id, depth])
    expect(rows).toEqual([
      ['planner', 0],
      ['coder', 1],
      ['tester', 2],
      ['solo', 0],
      [null, 0],
    ])
    // A parent's total is its own load plus every descendant's.
    expect(m.agents[0].total.in_flight).toBe(3)
  })

  it('reports no hostname or OS that no client sent', () => {
    const [m] = buildClientTree(sessions([agent('10.0.0.5', null)]))
    expect(m.hostname).toBeNull()
    expect(m.os).toBeNull()
    expect(m.agentCount).toBe(0)
  })

  it('gives a parent seen only as a parent a node of its own', () => {
    const [m] = buildClientTree(
      sessions([agent('10.0.0.5', 'worker', { parent_agent_id: 'boss' })]),
    )
    expect(m.agents.map((a) => a.id)).toEqual(['boss'])
    expect(m.agents[0].session).toBeNull()
    expect(m.agents[0].children[0].id).toBe('worker')
    expect(m.agentCount).toBe(1)
    expect(m.subAgentCount).toBe(1)
  })

  it('cuts a parent loop instead of hiding the agents in it', () => {
    const [m] = buildClientTree(
      sessions([
        agent('10.0.0.5', 'a', { parent_agent_id: 'b' }),
        agent('10.0.0.5', 'b', { parent_agent_id: 'a' }),
        agent('10.0.0.5', 'c', { parent_agent_id: 'a' }),
      ]),
    )
    const ids = flattenAgents(m.agents).map(({ node }) => node.id)
    expect(ids.sort()).toEqual(['a', 'b', 'c'])
  })

  it('uses the most recently reported hostname and lists the others', () => {
    const [m] = buildClientTree(
      sessions([
        agent('10.0.0.5', 'a', { hostname: 'old', last_seen_ms: 1 }),
        agent('10.0.0.5', 'b', { hostname: 'new', last_seen_ms: 2 }),
      ]),
    )
    expect(m.hostname).toBe('new')
    expect(m.hostnames).toEqual(['new', 'old'])
  })

  it('narrows to a model and keeps only active machines when asked', () => {
    const report = sessions([
      agent('10.0.0.5', 'a', {}, { model: 'qwen3' }),
      { ...agent('10.0.0.6', 'b'), active: false },
    ])
    expect(buildClientTree(report, { model: 'qwen3' }).map((m) => m.ip)).toEqual(['10.0.0.5'])
    expect(buildClientTree(report, { activeOnly: true }).map((m) => m.ip)).toEqual(['10.0.0.5'])
  })

  it('hides a collapsed agent’s sub-agents', () => {
    const [m] = buildClientTree(
      sessions([
        agent('10.0.0.5', 'p'),
        agent('10.0.0.5', 'c', { parent_agent_id: 'p' }),
      ]),
    )
    expect(flattenAgents(m.agents, new Set([m.agents[0].key]))).toHaveLength(1)
  })

  it('reads a report from a backend without agent fields', () => {
    const [m] = buildClientTree(sessions([client('10.0.0.5', [sessionModel('llama3')])]))
    expect(m.agents.map((a) => a.id)).toEqual([null])
  })
})

describe('client programs', () => {
  it('lists each client program a machine used, once', () => {
    const [m] = buildClientTree(
      sessions([
        agent('10.0.0.5', 'ses_a', { client: 'opencode 2.5.1' }),
        agent('10.0.0.5', 'ses_b', { client: 'opencode 2.5.1' }),
        agent('10.0.0.5', 'VS Code', { client: 'VS Code (Copilot Chat 0.44.0)' }),
        agent('10.0.0.5', null),
      ]),
    )
    expect(m.clients).toEqual(['VS Code (Copilot Chat 0.44.0)', 'opencode 2.5.1'])
  })
})

describe('reverse DNS names', () => {
  it('names a machine from DNS only when no client reported a hostname', () => {
    const [dnsOnly] = buildClientTree(
      sessions([agent('10.0.0.5', null, { resolved_hostname: 'ws-05.lab' })]),
    )
    expect(dnsOnly.hostname).toBe('ws-05.lab')
    expect(dnsOnly.hostnameFromDns).toBe(true)

    const [reported] = buildClientTree(
      sessions([
        agent('10.0.0.5', 'a', { hostname: 'ami-laptop', resolved_hostname: 'ws-05.lab' }),
      ]),
    )
    expect(reported.hostname).toBe('ami-laptop')
    expect(reported.hostnameFromDns).toBe(false)
  })
})
