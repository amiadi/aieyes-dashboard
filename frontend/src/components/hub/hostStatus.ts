import type { HostLinkStatus } from '@/types/hub'

/** How a host's link status reads, and the colour of its dot. */
export const HOST_STATUS: Record<HostLinkStatus, { label: string; dot: string }> = {
  online: { label: 'Online', dot: 'bg-[#76B900]' },
  stale: { label: 'No data', dot: 'bg-amber-400' },
  connecting: { label: 'Connecting', dot: 'bg-zinc-500' },
  offline: { label: 'Offline', dot: 'bg-red-500' },
}
