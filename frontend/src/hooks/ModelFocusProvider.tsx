import { useMemo, useState, type ReactNode } from 'react'
import { ModelFocusContext } from './useModelFocus'

export function ModelFocusProvider({ children }: { children: ReactNode }) {
  const [model, focus] = useState<string | null>(null)
  const value = useMemo(() => ({ model, focus }), [model])
  return <ModelFocusContext.Provider value={value}>{children}</ModelFocusContext.Provider>
}
