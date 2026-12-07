import { useLatestSnapshot } from '@/hooks/useMetricsStore'
import { useModelFocus } from '@/hooks/useModelFocus'
import { usePageSelection } from '@/hooks/usePageSelection'
import { useLiveMotion } from '@/hooks/useLiveMotion'
import { choiceKey, modelChoices } from '@/lib/modelChoices'
import { engineDisplayName } from '@/lib/format'

const ALL = ''

/**
 * Switches the page between the models active on this host. Choosing one
 * points every following engine panel at the engine serving it and narrows
 * the sessions panel to that model's clients; "All models" shows every engine
 * combined and every client. Shown only when there is more than one model to
 * choose between, and not while the page is being edited.
 */
export function ModelSwitcher() {
  const snapshot = useLatestSnapshot()
  const { model, focus } = useModelFocus()
  const { selectEngine } = usePageSelection()
  const live = useLiveMotion()
  const choices = modelChoices(snapshot)

  if (choices.length < 2 || !live) return null

  const current = choices.find((c) => c.model === model)
  const value = current ? choiceKey(current) : ALL

  function choose(key: string) {
    const choice = choices.find((c) => choiceKey(c) === key)
    if (!choice) {
      focus(null)
      selectEngine({ kind: 'all' })
      return
    }
    focus(choice.model)
    if (choice.endpoint) selectEngine({ kind: 'engine', endpoint: choice.endpoint })
  }

  return (
    <label className="shrink-0 flex items-center gap-1.5 rounded border border-white/[0.08] pl-2 pr-1.5 py-1 text-[10px] uppercase tracking-wider leading-none text-zinc-300">
      <span>Model</span>
      <select
        aria-label="Model"
        value={value}
        onChange={(event) => choose(event.target.value)}
        className="bg-transparent normal-case tracking-normal max-w-[16rem] cursor-pointer focus:outline-none"
      >
        <option value={ALL} className="bg-[#0d0d10] text-zinc-200">
          All models
        </option>
        {choices.map((choice) => (
          <option
            key={choiceKey(choice)}
            value={choiceKey(choice)}
            className="bg-[#0d0d10] text-zinc-200"
          >
            {choice.model}
            {choice.engineType ? ` (${engineDisplayName(choice.engineType)})` : ''}
          </option>
        ))}
      </select>
    </label>
  )
}
