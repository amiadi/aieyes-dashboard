import { engineModels } from './hubSummary'
import { sessionModels } from './sessions'
import type { EngineType, MetricsSnapshot } from '@/types/metrics'

/** One model the switcher offers, and the engine serving it if known. */
export interface ModelChoice {
  model: string
  engineType: EngineType | null
  endpoint: string | null
}

/**
 * Every model active on the host: each one a running engine serves, then any
 * other model the session proxy has seen requests for. Sorted by name, one
 * entry per model and engine.
 */
export function modelChoices(snapshot: MetricsSnapshot | null): ModelChoice[] {
  if (!snapshot) return []
  const choices: ModelChoice[] = []
  for (const engine of snapshot.engines ?? []) {
    if (engine.status.type !== 'Running') continue
    for (const model of engineModels(engine)) {
      choices.push({ model, engineType: engine.engine_type, endpoint: engine.endpoint })
    }
  }
  const served = new Set(choices.map((c) => c.model))
  for (const model of sessionModels(snapshot.sessions)) {
    if (!served.has(model)) choices.push({ model, engineType: null, endpoint: null })
  }
  return choices.sort(
    (a, b) => a.model.localeCompare(b.model) || (a.endpoint ?? '').localeCompare(b.endpoint ?? ''),
  )
}

/** The value a choice is stored under in the switcher. */
export function choiceKey(choice: ModelChoice): string {
  return `${choice.endpoint ?? ''}\u0000${choice.model}`
}
