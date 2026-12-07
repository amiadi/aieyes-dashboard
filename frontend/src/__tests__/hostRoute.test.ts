import { afterEach, describe, expect, it, vi } from 'vitest'
import { LOCAL_HOST, hostOf, selectHost, withHost } from '../lib/hostRoute'
import { navigateTo } from '../hooks/useRoute'

afterEach(() => {
  window.history.replaceState(null, '', '/')
})

describe('the host in the URL', () => {
  it('reads the host parameter, and nothing for none or empty', () => {
    expect(hostOf('?host=h200')).toBe('h200')
    expect(hostOf(`?host=${LOCAL_HOST}`)).toBe('local')
    expect(hostOf('')).toBeNull()
    expect(hostOf('?host=')).toBeNull()
  })

  it('sets and removes the host, keeping other parameters', () => {
    expect(withHost('', 'a')).toBe('?host=a')
    expect(withHost('?x=1', 'a')).toBe('?x=1&host=a')
    expect(withHost('?host=a&x=1', null)).toBe('?x=1')
    expect(withHost('?host=a', null)).toBe('')
  })

  it('selects a host without leaving the page, and says so to listeners', () => {
    window.history.replaceState(null, '', '/pages/watch')
    const listener = vi.fn()
    window.addEventListener('popstate', listener)
    selectHost('h200')
    window.removeEventListener('popstate', listener)
    expect(window.location.pathname).toBe('/pages/watch')
    expect(window.location.search).toBe('?host=h200')
    expect(listener).toHaveBeenCalledTimes(1)
  })

  it('stays on the host when moving to another page', () => {
    window.history.replaceState(null, '', '/?host=h200')
    navigateTo('/pages/other')
    expect(window.location.pathname).toBe('/pages/other')
    expect(window.location.search).toBe('?host=h200')
  })
})
