import { act, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import App from '../App'
import { MockWebSocket, substituteWebSocket } from '../test/websocket'
import { client, engine, host, sessionModel, sessions, snapshot } from '../test/hubFixtures'
import type { HubMessage } from '../types/hub'

substituteWebSocket()

/** A hub: lists hosts, accepts a new one, stores no dashboard document. */
function serveHub() {
  const fetchMock = vi.fn((url: string, init?: RequestInit) => {
    if (url.startsWith('/api/hosts')) {
      if (init?.method === 'POST') {
        const body = JSON.parse(String(init.body)) as { name: string; url: string }
        return Promise.resolve(
          new Response(JSON.stringify({ id: 'new', ...body, pinned: false }), { status: 201 }),
        )
      }
      return Promise.resolve(new Response('[]', { status: 200 }))
    }
    return Promise.resolve(new Response(null, { status: 204 }))
  })
  vi.stubGlobal('fetch', fetchMock)
  return fetchMock
}

function hubSocket(): MockWebSocket {
  const socket = MockWebSocket.instances.find((s) => s.url.endsWith('/ws/hub'))
  if (!socket) throw new Error('no hub socket')
  return socket
}

function sendHub(message: HubMessage) {
  act(() => hubSocket().receive(JSON.stringify(message)))
}

const BUSY_HOST = host('h200', {
  name: 'H200',
  pinned: true,
  snapshot: snapshot({
    timestamp_ms: 5000,
    engines: [
      engine('Vllm', 'http://127.0.0.1:8000', ['Qwen/Qwen3-32B']),
      engine('Ollama', 'http://127.0.0.1:11434', ['llama3:8b']),
    ],
    sessions: sessions([
      client('10.0.0.21', [sessionModel('Qwen/Qwen3-32B', { in_flight: 4, tokens_per_s: 120 })]),
      client('10.0.0.22', [sessionModel('llama3:8b', { in_flight: 1, tokens_per_s: 30 })]),
    ]),
  }),
})

const DOWN_HOST = host('a6000', {
  name: 'A6000',
  status: 'offline',
  error: 'Connection refused',
  snapshot: null,
})

async function openHub(path = '/') {
  window.history.replaceState(null, '', path)
  const fetchMock = serveHub()
  render(<App />)
  await waitFor(() =>
    expect(MockWebSocket.instances.some((s) => s.url.endsWith('/ws/hub'))).toBe(true),
  )
  act(() => hubSocket().connect())
  sendHub({ hosts: [BUSY_HOST, DOWN_HOST] })
  return fetchMock
}

beforeEach(() => {
  MockWebSocket.instances = []
})

afterEach(() => {
  vi.unstubAllGlobals()
  window.history.replaceState(null, '', '/')
})

describe('a hub', () => {
  it('opens on every host at once, with each one’s state, engines and sessions', async () => {
    await openHub()

    const busy = screen.getByRole('article', { name: 'H200' })
    expect(within(busy).getByText('Online')).toBeInTheDocument()
    expect(within(busy).getByText('Qwen/Qwen3-32B')).toBeInTheDocument()
    expect(within(busy).getByText('llama3:8b')).toBeInTheDocument()
    expect(within(busy).getByText(/2 active · 5 in flight · 150\.0 tok\/s/)).toBeInTheDocument()
    expect(within(busy).getByText(/heaviest 10\.0\.0\.21/)).toBeInTheDocument()
    // Pinned on the command line: no remove control.
    expect(within(busy).queryByRole('button', { name: 'Remove H200' })).toBeNull()

    const down = screen.getByRole('article', { name: 'A6000' })
    expect(within(down).getByText(/^Offline/)).toBeInTheDocument()
    expect(within(down).getByText('Connection refused')).toBeInTheDocument()
    expect(within(down).getByRole('button', { name: 'Remove A6000' })).toBeInTheDocument()

    const totals = screen.getByRole('region', { name: 'All hosts' })
    expect(within(totals).getByText('1/2')).toBeInTheDocument()
  })

  it('adds a host from the overview', async () => {
    const fetchMock = await openHub()
    await userEvent.click(screen.getByRole('button', { name: '+ Add host' }))
    await userEvent.type(screen.getByRole('textbox', { name: 'Host name' }), 'Lab')
    await userEvent.type(screen.getByRole('textbox', { name: 'Agent URL' }), '10.0.0.9:3333')
    await userEvent.click(screen.getByRole('button', { name: 'Add' }))

    const post = fetchMock.mock.calls.find(([, init]) => init?.method === 'POST')
    expect(post?.[0]).toBe('/api/hosts')
    expect(JSON.parse(String(post?.[1]?.body))).toEqual({ name: 'Lab', url: '10.0.0.9:3333' })
    await waitFor(() => expect(screen.queryByRole('textbox', { name: 'Host name' })).toBeNull())
  })

  it('goes into one host’s dashboard and back, keeping the host in the URL', async () => {
    await openHub()
    const card = screen.getByRole('article', { name: 'H200' })
    await userEvent.click(within(card).getByRole('button', { name: 'H200' }))

    expect(window.location.search).toBe('?host=h200')
    const hosts = await screen.findByRole('navigation', { name: 'Hosts' })
    expect(within(hosts).getByRole('button', { name: 'H200' })).toHaveAttribute(
      'aria-current',
      'page',
    )

    await userEvent.click(within(hosts).getByRole('button', { name: 'All hosts' }))
    expect(window.location.search).toBe('')
    expect(screen.getByRole('article', { name: 'H200' })).toBeInTheDocument()
  })

  it('shows a host’s clients on its Sessions page, narrowed by the model switcher', async () => {
    await openHub('/pages/sessions?host=h200')
    // The page reads the host's snapshot off the hub stream.
    sendHub({ hosts: [BUSY_HOST, DOWN_HOST] })

    const panel = await screen.findByRole('region', { name: 'Client Sessions' })
    await waitFor(() => expect(within(panel).getByText('10.0.0.21')).toBeInTheDocument())
    const rows = within(panel).getAllByRole('row').slice(1)
    expect(rows.map((r) => within(r).getAllByRole('cell')[0].textContent)).toEqual([
      '10.0.0.21',
      '10.0.0.22',
    ])

    const switcher = screen.getByRole('combobox', { name: 'Model' })
    const llama = within(switcher)
      .getAllByRole('option')
      .find((o) => o.textContent?.startsWith('llama3:8b'))!
    await userEvent.selectOptions(switcher, llama)

    expect(within(panel).getByText('Model: llama3:8b', { exact: false })).toBeInTheDocument()
    expect(within(panel).queryByText('10.0.0.21')).toBeNull()
    expect(within(panel).getByText('10.0.0.22')).toBeInTheDocument()
  })
})

describe('the Agents page', () => {
  it('shows each client machine with its agents and their sub-agents', async () => {
    const withAgents = host('z8', {
      name: 'Z8',
      pinned: true,
      snapshot: snapshot({
        timestamp_ms: 5000,
        engines: [engine('Ollama', 'http://127.0.0.1:11434', ['llama3:8b'])],
        sessions: sessions([
          {
            ...client('10.0.0.31', [sessionModel('llama3:8b', { in_flight: 1 })]),
            agent_id: 'planner',
            hostname: 'build-01',
            os: 'Ubuntu 24.04',
            client: 'opencode 2.5.1',
          },
          {
            ...client('10.0.0.31', [sessionModel('llama3:8b', { in_flight: 2 })]),
            agent_id: 'coder',
            parent_agent_id: 'planner',
          },
          client('10.0.0.32', [sessionModel('llama3:8b')]),
        ]),
      }),
    })
    window.history.replaceState(null, '', '/pages/agents?host=z8')
    serveHub()
    render(<App />)
    await waitFor(() =>
      expect(MockWebSocket.instances.some((s) => s.url.endsWith('/ws/hub'))).toBe(true),
    )
    act(() => hubSocket().connect())
    sendHub({ hosts: [withAgents] })

    const panel = await screen.findByRole('region', { name: 'Client Agents' })
    const machine = await within(panel).findByRole('region', { name: 'Client 10.0.0.31' })
    expect(within(machine).getByText('build-01')).toBeInTheDocument()
    expect(within(machine).getByText('Ubuntu 24.04')).toBeInTheDocument()
    expect(within(machine).getByText('1 agent')).toBeInTheDocument()
    expect(within(machine).getByText('1 sub-agent')).toBeInTheDocument()
    // The client program, on the machine and on the agent that used it.
    expect(within(machine).getAllByText('opencode 2.5.1')).toHaveLength(2)
    const rows = within(machine).getAllByRole('row').slice(1)
    expect(rows.map((r) => within(r).getAllByRole('cell')[0].textContent)).toEqual([
      'planneropencode 2.5.1',
      'coder',
    ])
    expect(within(rows[0]).getByText('Yes · 1')).toBeInTheDocument()

    // No headers: the address alone, hostname and OS unknown, not guessed.
    const plain = within(panel).getByRole('region', { name: 'Client 10.0.0.32' })
    expect(within(plain).getAllByText('unknown')).toHaveLength(2)
    expect(within(plain).getByText('Unnamed (no agent header)')).toBeInTheDocument()

    await userEvent.click(within(machine).getByRole('button', { name: 'Collapse planner' }))
    expect(within(machine).queryByText('coder')).toBeNull()
  })
})

describe('an instance that is not a hub', () => {
  it('shows its own dashboard with no host bar, and says the sessions need a proxy', async () => {
    const fetchMock = vi.fn((url: string) =>
      Promise.resolve(
        url.startsWith('/api/hosts')
          ? new Response('not a hub', { status: 404 })
          : new Response(null, { status: 204 }),
      ),
    )
    vi.stubGlobal('fetch', fetchMock)
    window.history.replaceState(null, '', '/pages/sessions')
    render(<App />)
    await waitFor(() => expect(MockWebSocket.instances.length).toBeGreaterThan(0))
    act(() => MockWebSocket.instances[0].receive(JSON.stringify(snapshot())))

    const panel = await screen.findByRole('region', { name: 'Client Sessions' })
    expect(within(panel).getByText(/No session proxy on this host/)).toBeInTheDocument()
    expect(screen.queryByRole('navigation', { name: 'Hosts' })).toBeNull()
    expect(MockWebSocket.instances.every((s) => !s.url.endsWith('/ws/hub'))).toBe(true)
  })
})
