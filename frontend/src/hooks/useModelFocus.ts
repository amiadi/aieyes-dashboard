import { createContext, useContext } from 'react'

/**
 * The model a page is focused on, chosen with the model switcher: the
 * sessions panel shows only that model's clients and figures. Null is every
 * model. Session state, like the rest of the page selection — choosing a model
 * to look at is not a change to what everyone else sees.
 */
export interface ModelFocus {
  model: string | null
  focus: (model: string | null) => void
}

const NO_FOCUS: ModelFocus = { model: null, focus: () => {} }

/** Exported for `ModelFocusProvider`; read it through `useModelFocus`. */
export const ModelFocusContext = createContext<ModelFocus>(NO_FOCUS)

export function useModelFocus(): ModelFocus {
  return useContext(ModelFocusContext)
}
