import type { HostEntry, HostLinkStatus, HubMessage } from "../types/hub";

export const HOSTS_URL = "/api/hosts";
export const HUB_STREAM_PATH = "/ws/hub";

const STATUSES: readonly HostLinkStatus[] = [
  "connecting",
  "online",
  "stale",
  "offline",
];

/**
 * Parses one `/ws/hub` message. Returns `null` for anything that is not the
 * hub format, so a stray frame is dropped instead of breaking the view.
 */
export function parseHubMessage(text: string): HubMessage | null {
  let value: unknown;
  try {
    value = JSON.parse(text);
  } catch {
    return null;
  }
  if (typeof value !== "object" || value === null) return null;
  const hosts = (value as { hosts?: unknown }).hosts;
  if (!Array.isArray(hosts)) return null;
  const valid = hosts.every(
    (h) =>
      typeof h === "object" &&
      h !== null &&
      typeof h.id === "string" &&
      typeof h.name === "string" &&
      typeof h.url === "string" &&
      STATUSES.includes(h.status),
  );
  return valid ? (value as HubMessage) : null;
}

/** Whether this instance is a hub, read from whether it lists hosts. */
export async function isHub(): Promise<boolean> {
  try {
    const response = await fetch(HOSTS_URL);
    return response.ok;
  } catch {
    return false;
  }
}

/** The hosts the hub watches. */
export async function listHosts(): Promise<HostEntry[]> {
  const response = await fetch(HOSTS_URL);
  if (!response.ok) throw new Error(await errorText(response));
  return (await response.json()) as HostEntry[];
}

/** Adds a host; rejects with the server's reason when it refuses. */
export async function addHost(name: string, url: string): Promise<HostEntry> {
  const response = await fetch(HOSTS_URL, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ name, url }),
  });
  if (!response.ok) throw new Error(await errorText(response));
  return (await response.json()) as HostEntry;
}

/** Removes a host added from the UI. */
export async function removeHost(id: string): Promise<void> {
  const response = await fetch(`${HOSTS_URL}/${encodeURIComponent(id)}`, {
    method: "DELETE",
  });
  if (!response.ok) throw new Error(await errorText(response));
}

async function errorText(response: Response): Promise<string> {
  const text = await response.text().catch(() => "");
  return text || `HTTP ${response.status}`;
}
