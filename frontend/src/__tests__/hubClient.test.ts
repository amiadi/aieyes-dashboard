import { afterEach, describe, expect, it, vi } from "vitest";
import {
  addHost,
  isHub,
  listHosts,
  parseHubMessage,
  removeHost,
} from "../lib/hub";

function respondWith(response: Response) {
  const fetchMock = vi.fn<
    (url: string, init?: RequestInit) => Promise<Response>
  >(() => Promise.resolve(response));
  vi.stubGlobal("fetch", fetchMock);
  return fetchMock;
}

afterEach(() => {
  vi.unstubAllGlobals();
});

const HOST = {
  id: "h200",
  name: "H200",
  url: "http://10.0.0.5:3000",
  pinned: false,
  status: "online",
  last_seen_ms: 1,
  error: null,
  snapshot: null,
};

describe("parseHubMessage", () => {
  it("accepts a hub message", () => {
    const parsed = parseHubMessage(JSON.stringify({ hosts: [HOST] }));
    expect(parsed?.hosts[0].id).toBe("h200");
    expect(parsed?.hosts[0].status).toBe("online");
  });

  it("accepts a hub watching nothing", () => {
    expect(parseHubMessage('{"hosts":[]}')).toEqual({ hosts: [] });
  });

  it("rejects anything that is not the hub format", () => {
    expect(parseHubMessage("not json")).toBeNull();
    expect(parseHubMessage("null")).toBeNull();
    expect(parseHubMessage('{"gpu":{}}')).toBeNull();
    expect(
      parseHubMessage(
        JSON.stringify({ hosts: [{ ...HOST, status: "weird" }] }),
      ),
    ).toBeNull();
    expect(
      parseHubMessage(JSON.stringify({ hosts: [{ ...HOST, id: 3 }] })),
    ).toBeNull();
  });
});

describe("hosts API client", () => {
  it("reads hub mode from whether hosts are listed", async () => {
    respondWith(new Response("[]", { status: 200 }));
    expect(await isHub()).toBe(true);
    respondWith(new Response("not a hub", { status: 404 }));
    expect(await isHub()).toBe(false);
  });

  it("lists hosts", async () => {
    respondWith(new Response(JSON.stringify([HOST]), { status: 200 }));
    expect((await listHosts())[0].name).toBe("H200");
  });

  it("adds a host with a JSON body", async () => {
    const fetchMock = respondWith(
      new Response(JSON.stringify(HOST), { status: 201 }),
    );
    const entry = await addHost("H200", "10.0.0.5:3000");
    expect(entry.id).toBe("h200");
    const [url, init] = fetchMock.mock.calls[0];
    expect(url).toBe("/api/hosts");
    expect(init?.method).toBe("POST");
    expect(JSON.parse(init?.body as string)).toEqual({
      name: "H200",
      url: "10.0.0.5:3000",
    });
  });

  it("surfaces the server's reason when a host is refused", async () => {
    respondWith(
      new Response("a host with this URL is already watched", { status: 409 }),
    );
    await expect(addHost("x", "a:1")).rejects.toThrow("already watched");
  });

  it("removes a host by its encoded id", async () => {
    const fetchMock = respondWith(new Response(null, { status: 204 }));
    await removeHost("a b");
    const [url, init] = fetchMock.mock.calls[0];
    expect(url).toBe("/api/hosts/a%20b");
    expect(init?.method).toBe("DELETE");
  });
});
