import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import { HUB_STREAM_PATH, isHub, parseHubMessage } from '@/lib/hub'
import { HubContext, type HubState } from './useHub'
import type { ConnectionStatus } from './useMetrics'
import type { HubMessage } from '@/types/hub'

/**
 * Asks once whether this instance is a hub, and if it is, holds the `/ws/hub`
 * stream open for everything below it — the host bar, the overview and a
 * watched host's dashboard all read the one connection.
 */
export function HubProvider({ children }: { children: ReactNode }) {
  const [enabled, setEnabled] = useState<boolean | null>(null)
  const [message, setMessage] = useState<HubMessage | null>(null)
  const [status, setStatus] = useState<ConnectionStatus>('disconnected')
  const [generation, setGeneration] = useState(0)
  const attempt = useRef(0)

  useEffect(() => {
    let cancelled = false
    void isHub().then((answer) => {
      if (!cancelled) setEnabled(answer)
    })
    return () => {
      cancelled = true
    }
  }, [])

  useEffect(() => {
    if (!enabled) return
    let socket: WebSocket | null = null
    let retry: ReturnType<typeof setTimeout> | null = null
    let closed = false

    function connect() {
      const scheme = window.location.protocol === 'https:' ? 'wss:' : 'ws:'
      const ws = new WebSocket(`${scheme}//${window.location.host}${HUB_STREAM_PATH}`)
      socket = ws
      ws.onopen = () => {
        attempt.current = 0
        setStatus('connected')
      }
      ws.onmessage = (event) => {
        const parsed = parseHubMessage(String(event.data))
        if (parsed) setMessage(parsed)
      }
      ws.onclose = () => {
        if (closed) return
        setStatus('reconnecting')
        const delay = Math.min(1000 * 2 ** attempt.current, 10000)
        attempt.current++
        retry = setTimeout(connect, delay)
      }
      ws.onerror = () => ws.close()
    }

    connect()
    return () => {
      closed = true
      if (retry) clearTimeout(retry)
      socket?.close()
    }
  }, [enabled, generation])

  // A host added or removed shows up on the next hub tick by itself; the
  // reconnect only shortens the wait when the stream had dropped.
  const refresh = useCallback(() => {
    if (status !== 'connected') setGeneration((g) => g + 1)
  }, [status])

  const value = useMemo(
    (): HubState => ({ enabled, message, status, refresh }),
    [enabled, message, status, refresh],
  )
  return <HubContext.Provider value={value}>{children}</HubContext.Provider>
}
