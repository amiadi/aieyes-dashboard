import { describe, expect, it } from 'vitest'
import { engineModels, hubTotals, summarizeSnapshot } from '../lib/hubSummary'
import { modelChoices } from '../lib/modelChoices'
import { client, engine, gpu, host, sessionModel, sessions, snapshot } from '../test/hubFixtures'

describe('summarizeSnapshot', () => {
  it('is null without a snapshot', () => {
    expect(summarizeSnapshot(null)).toBeNull()
  })

  it('averages GPU utilization and sums GPU memory', () => {
    const s = summarizeSnapshot(snapshot({ gpus: [gpu(0, 20), gpu(1, 60)] }))!
    expect(s.gpuCount).toBe(2)
    expect(s.gpuUtilPercent).toBe(40)
    expect(s.gpuMemoryUsedBytes).toBe(140 * 1024 ** 3)
    expect(s.gpuMemoryTotalBytes).toBe(282 * 1024 ** 3)
    expect(s.cpuPercent).toBe(20)
  })

  it('lists each engine with the models it serves', () => {
    const s = summarizeSnapshot(
      snapshot({
        engines: [
          engine('Vllm', 'http://127.0.0.1:8000', ['Qwen/Qwen3-32B']),
          engine('Ollama', 'http://127.0.0.1:11434', ['llama3:8b', 'qwen3:4b']),
          engine('Ollama', 'http://127.0.0.1:11500', ['x'], false),
        ],
      }),
    )!
    expect(s.engines.map((e) => [e.engineType, e.running, e.models])).toEqual([
      ['Vllm', true, ['Qwen/Qwen3-32B']],
      ['Ollama', true, ['llama3:8b', 'qwen3:4b']],
      ['Ollama', false, ['x']],
    ])
  })

  it('says there is no proxy when the host runs none', () => {
    expect(summarizeSnapshot(snapshot())!.sessions).toBeNull()
  })

  it('counts active sessions and names the heaviest', () => {
    const s = summarizeSnapshot(
      snapshot({
        sessions: sessions([
          client('10.0.0.1', [sessionModel('m', { in_flight: 3, tokens_per_s: 50 })]),
          client('10.0.0.2', [sessionModel('m', { in_flight: 1, tokens_per_s: 5 })]),
          client('10.0.0.3', [sessionModel('m')], false),
        ]),
      }),
    )!
    expect(s.sessions).toEqual({
      active: 2,
      inFlight: 4,
      tokensPerS: 55,
      heaviest: { clientIp: '10.0.0.1', inFlight: 3, tokensPerS: 50 },
    })
  })
})

describe('hubTotals', () => {
  it('adds up every host and counts the online ones', () => {
    const totals = hubTotals([
      host('a', {
        snapshot: snapshot({
          gpus: [gpu(0, 1), gpu(1, 1)],
          engines: [engine('Vllm', 'http://a:8000', ['m'])],
          sessions: sessions([client('1.1.1.1', [sessionModel('m', { in_flight: 2 })])]),
        }),
      }),
      host('b', { status: 'offline', snapshot: null }),
    ])
    expect(totals).toEqual({
      hosts: 2,
      online: 1,
      gpus: 2,
      runningEngines: 1,
      activeSessions: 1,
      inFlight: 2,
      tokensPerS: 0,
    })
  })
})

describe('engineModels', () => {
  it('is the loaded list for an on-demand engine, the one model otherwise', () => {
    expect(engineModels(engine('Ollama', 'e', ['a', 'b']))).toEqual(['a', 'b'])
    expect(engineModels(engine('Vllm', 'e', ['q']))).toEqual(['q'])
  })
})

describe('modelChoices', () => {
  it('offers every model a running engine serves, then models only sessions used', () => {
    const choices = modelChoices(
      snapshot({
        engines: [
          engine('Ollama', 'http://127.0.0.1:11434', ['qwen3:4b', 'llama3:8b']),
          engine('Vllm', 'http://127.0.0.1:8000', ['Qwen/Qwen3-32B']),
          engine('Vllm', 'http://127.0.0.1:8001', ['stopped-model'], false),
        ],
        sessions: sessions([
          client('1.1.1.1', [sessionModel('gone-model'), sessionModel('llama3:8b')]),
        ]),
      }),
    )
    expect(choices.map((c) => [c.model, c.endpoint])).toEqual([
      ['gone-model', null],
      ['llama3:8b', 'http://127.0.0.1:11434'],
      ['Qwen/Qwen3-32B', 'http://127.0.0.1:8000'],
      ['qwen3:4b', 'http://127.0.0.1:11434'],
    ])
  })

  it('offers nothing without a snapshot', () => {
    expect(modelChoices(null)).toEqual([])
  })
})
