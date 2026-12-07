/**
 * Which host a hub's browser is looking at, carried in the URL's `?host=`
 * so a reload, a bookmark and the back button all land on the same host.
 *
 * - no `host` parameter: the hub's overview of every host;
 * - `host=local`: the hub's own machine, as on an instance that is not a hub;
 * - `host=<id>`: one watched host, by its id from `/api/hosts`.
 *
 * On an instance that is not a hub the parameter is ignored.
 */

/** The hub's own machine. Not a valid host id: ids are slugs of names, and a
 *  host named "local" is given `local-2`. */
export const LOCAL_HOST = 'local'

export function hostOf(search: string): string | null {
  const value = new URLSearchParams(search).get('host')
  return value ? value : null
}

/** `search` with the host set, or removed for null. Other parameters stay. */
export function withHost(search: string, host: string | null): string {
  const params = new URLSearchParams(search)
  if (host === null) params.delete('host')
  else params.set('host', host)
  const next = params.toString()
  return next ? `?${next}` : ''
}

/** Shows another host without reloading; the page path is kept. */
export function selectHost(host: string | null): void {
  const search = withHost(window.location.search, host)
  if (search === window.location.search) return
  window.history.pushState(null, '', `${window.location.pathname}${search}`)
  window.dispatchEvent(new PopStateEvent('popstate'))
}
