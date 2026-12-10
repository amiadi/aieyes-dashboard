import { describe, expect, it } from 'vitest'
import { rankSessions, sessionKey, sessionModels } from '../lib/sessions'
import type { SessionModelReport, SessionReport, SessionsReport } from '../types/metrics'

function model(name: string, over: Partial<SessionModelReport> = {}): SessionModelReport {
  return {
    model: name,
    upstream: 'http://127.0.0.1:11434',
    in_flight: 0,
    requests: 1,
    errors: 0,
    prompt_tokens: 10,
    completion_tokens: 20,
    tokens_per_s: 0,
    mean_ttft_ms: null,
    ...over,
  }
}

function client(ip: string, models: SessionModelReport[], active = true): SessionReport {
  const sum = (
    k: 'in_flight' | 'requests' | 'errors' | 'prompt_tokens' | 'completion_tokens' | 'tokens_per_s',
  ) => models.reduce((t, m) => t + m[k], 0)
  return {
    client_ip: ip,
    active,
    in_flight: sum('in_flight'),
    requests: sum('requests'),
    errors: sum('errors'),
    prompt_tokens: sum('prompt_tokens'),
    completion_tokens: sum('completion_tokens'),
    tokens_per_s: sum('tokens_per_s'),
    mean_ttft_ms: null,
    first_seen_ms: 0,
    last_seen_ms: 0,
    estimated: false,
    models,
  }
}

const REPORT: SessionsReport = {
  proxies: [{ listen: '0.0.0.0:11435', upstream: 'http://127.0.0.1:11434' }],
  rate_window_s: 10,
  idle_after_s: 60,
  clients: [
    client('10.0.0.2', [model('llama3', { in_flight: 1, tokens_per_s: 40 })]),
    client('10.0.0.1', [
      model('llama3', { tokens_per_s: 5, mean_ttft_ms: 100 }),
      model('qwen3', {
        in_flight: 3,
        tokens_per_s: 90,
        completion_tokens: 500,
        mean_ttft_ms: 300,
      }),
    ]),
    client('10.0.0.3', [model('qwen3')], false),
  ],
}

describe('rankSessions', () => {
  it('puts the session with most requests in flight first by default', () => {
    expect(rankSessions(REPORT).map((c) => c.client_ip)).toEqual([
      '10.0.0.1',
      '10.0.0.2',
      '10.0.0.3',
    ])
  })

  it('ranks by the chosen figure', () => {
    expect(rankSessions(REPORT, { sort: 'completion_tokens' })[0].client_ip).toBe('10.0.0.1')
    expect(rankSessions(REPORT, { sort: 'requests' })[0].client_ip).toBe('10.0.0.1')
  })

  it("narrows each session to one model's figures", () => {
    const llama = rankSessions(REPORT, { model: 'llama3' })
    expect(llama.map((c) => c.client_ip)).toEqual(['10.0.0.2', '10.0.0.1'])
    const narrowed = llama[1]
    expect(narrowed.in_flight).toBe(0)
    expect(narrowed.tokens_per_s).toBe(5)
    expect(narrowed.mean_ttft_ms).toBe(100)
    expect(narrowed.models.map((m) => m.model)).toEqual(['llama3'])
  })

  it('can leave idle sessions out', () => {
    expect(rankSessions(REPORT, { activeOnly: true }).map((c) => c.client_ip)).not.toContain(
      '10.0.0.3',
    )
  })

  it('is empty without a proxy', () => {
    expect(rankSessions(null)).toEqual([])
    expect(rankSessions(undefined, { model: 'x' })).toEqual([])
  })
})

describe('sessionModels', () => {
  it('lists every model any session used, once, by name', () => {
    expect(sessionModels(REPORT)).toEqual(['llama3', 'qwen3'])
    expect(sessionModels(null)).toEqual([])
  })
})

describe('sessionKey', () => {
  it('tells two agents on one address apart, and keeps a plain client’s key its address', () => {
    const plain = client('10.0.0.1', [model('llama3')])
    const a = { ...plain, agent_id: 'planner' }
    const b = { ...plain, agent_id: 'coder' }
    expect(sessionKey(plain)).toBe('10.0.0.1')
    expect(new Set([sessionKey(plain), sessionKey(a), sessionKey(b)]).size).toBe(3)
  })

  it('orders sessions of one address by agent id when their load ties', () => {
    const plain = client('10.0.0.1', [model('llama3')])
    const ranked = rankSessions({
      ...REPORT,
      clients: [
        { ...plain, agent_id: 'b' },
        { ...plain, agent_id: 'a' },
      ],
    })
    expect(ranked.map((c) => c.agent_id)).toEqual(['a', 'b'])
  })
})
