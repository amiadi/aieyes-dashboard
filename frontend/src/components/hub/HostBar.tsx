import { useHub } from '@/hooks/useHub'
import { LOCAL_HOST, selectHost } from '@/lib/hostRoute'
import { HOST_STATUS } from './hostStatus'

/**
 * A hub's host tabs: the overview, this machine, and every watched host with
 * its link status. Shown above a dashboard page on a hub only; `active` is the
 * host the page is showing.
 */
export function HostBar({ active }: { active: string | null }) {
  const { message } = useHub()
  const hosts = message?.hosts ?? []

  return (
    <nav
      aria-label="Hosts"
      className="shrink-0 border-b border-white/[0.04] px-4 py-1 flex items-center gap-1 overflow-x-auto text-xs"
    >
      <HostTab label="All hosts" selected={active === null} onSelect={() => selectHost(null)} />
      <HostTab
        label="This hub"
        selected={active === LOCAL_HOST}
        onSelect={() => selectHost(LOCAL_HOST)}
      />
      <span aria-hidden="true" className="mx-1 h-4 w-px bg-white/[0.08]" />
      {hosts.map((host) => (
        <HostTab
          key={host.id}
          label={host.name}
          dot={HOST_STATUS[host.status].dot}
          title={`${host.url} — ${HOST_STATUS[host.status].label}`}
          selected={active === host.id}
          onSelect={() => selectHost(host.id)}
        />
      ))}
    </nav>
  )
}

function HostTab({
  label,
  selected,
  onSelect,
  dot,
  title,
}: {
  label: string
  selected: boolean
  onSelect: () => void
  dot?: string
  title?: string
}) {
  return (
    <button
      type="button"
      title={title}
      aria-current={selected ? 'page' : undefined}
      onClick={onSelect}
      className={`shrink-0 flex items-center gap-1.5 rounded px-2 py-1 transition-colors ${
        selected ? 'bg-white/[0.08] text-zinc-50' : 'text-zinc-400 hover:text-zinc-200'
      }`}
    >
      {dot && <span aria-hidden="true" className={`h-1.5 w-1.5 rounded-full ${dot}`} />}
      {label}
    </button>
  )
}
