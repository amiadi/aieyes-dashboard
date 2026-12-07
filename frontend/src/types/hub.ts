import type { MetricsSnapshot } from "./metrics";

/**
 * Hub mode wire format (`/ws/hub`, `/api/hosts`). Mirrors `src/hub/` on the
 * Rust side: one entry per watched host, each carrying that host's latest
 * single-host snapshot unchanged.
 */

/** The state of the hub's link to one host. */
export type HostLinkStatus = "connecting" | "online" | "stale" | "offline";

/** A watched host as `/api/hosts` lists it. */
export interface HostEntry {
  id: string;
  name: string;
  /** The agent's dashboard base URL, `http://host:port`. */
  url: string;
  /** Named on the hub's command line: cannot be removed from the UI. */
  pinned: boolean;
}

/** One host on the `/ws/hub` stream. */
export interface HostReport extends HostEntry {
  status: HostLinkStatus;
  /** When the last snapshot arrived, in Unix milliseconds. */
  last_seen_ms: number | null;
  /** Why the last connection attempt failed, while offline. */
  error: string | null;
  /** The agent's latest `/ws` message; kept while stale or offline. */
  snapshot: MetricsSnapshot | null;
}

/** One `/ws/hub` message. */
export interface HubMessage {
  hosts: HostReport[];
}
