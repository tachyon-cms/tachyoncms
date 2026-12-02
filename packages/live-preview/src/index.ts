/** A document as the API answers it. */
export type Doc = Record<string, unknown>;

/** The admin's form, unsaved, after each change. */
export interface LivePreviewMessage {
  type: "tachyon-live-preview";
  collection?: string;
  global?: string;
  id?: string;
  data: Doc;
}

/** A `populate` token for the live preview route, after `ready` and on each rotation. */
export interface TokenMessage {
  type: "tachyon-live-preview-token";
  token: string;
  expiresAt: string;
}

/** Sent after each save, autosave and publish. */
export interface DocumentEventMessage {
  type: "tachyon-document-event";
  collection?: string;
  global?: string;
  id: string;
  operation: "create" | "update" | "delete" | "publish";
}

/** Sends a request in place of `fetch`, to add headers or route it through a proxy. */
export type RequestHandler = (url: string, init: RequestInit) => Promise<Response>;

export interface SubscribeOptions<T extends Doc = Doc> {
  /** Called with the document as it would read after a save. */
  callback: (data: T) => void;
  /** Where the admin and the API are served, such as `https://cms.example.com`. */
  serverURL: string;
  /** How deep to populate links, 0 to 5. The server's default is 1. */
  depth?: number;
  /** The API's path on `serverURL`. Defaults to `/api`. */
  apiRoute?: string;
  requestHandler?: RequestHandler;
}

export interface MergeDataOptions {
  serverURL: string;
  apiRoute?: string;
  /** The `populate` token. Sent as `Authorization: Bearer`, never in the URL. */
  token: string;
  collection?: string;
  global?: string;
  id?: string;
  data: Doc;
  depth?: number;
  signal?: AbortSignal;
  requestHandler?: RequestHandler;
}

/** A live preview request the server refused. `status` 401 means the token has ended. */
export class LivePreviewError extends Error {
  constructor(readonly status: number) {
    super(`live preview request failed with ${status}`);
    this.name = "LivePreviewError";
  }
}

/** How long a burst of changes waits before one request goes out. */
const DEBOUNCE_MS = 100;

/** `serverURL` as a browser writes `event.origin`: scheme, host and port, no path. */
function originOf(serverURL: string): string {
  return new URL(serverURL).origin;
}

function isObject(v: unknown): v is Record<string, unknown> {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}

function fromServer(event: MessageEvent, serverURL: string): boolean {
  return event.origin === originOf(serverURL) && isObject(event.data);
}

/** A form change from the admin at `serverURL`. Messages from any other origin are false. */
export function isLivePreviewEvent(
  event: MessageEvent,
  serverURL: string,
): event is MessageEvent<LivePreviewMessage> {
  return (
    fromServer(event, serverURL) &&
    event.data.type === "tachyon-live-preview" &&
    isObject(event.data.data)
  );
}

/** A save, autosave or publish from the admin at `serverURL`. */
export function isDocumentEvent(
  event: MessageEvent,
  serverURL: string,
): event is MessageEvent<DocumentEventMessage> {
  return fromServer(event, serverURL) && event.data.type === "tachyon-document-event";
}

function isTokenEvent(event: MessageEvent, serverURL: string): event is MessageEvent<TokenMessage> {
  return (
    fromServer(event, serverURL) &&
    event.data.type === "tachyon-live-preview-token" &&
    typeof event.data.token === "string"
  );
}

/** Tells the admin this page is listening, so it sends the form and a token. */
export function ready(serverURL: string): void {
  const admin = window.opener || window.parent;
  if (admin && admin !== window) {
    admin.postMessage({ type: "tachyon-live-preview", ready: true }, originOf(serverURL));
  }
}

/** The live preview route for a document or a global. */
function routeOf(o: MergeDataOptions): string {
  const base = o.serverURL.replace(/\/+$/, "") + (o.apiRoute ?? "/api").replace(/\/+$/, "");
  const seg = encodeURIComponent;
  if (o.global) return `${base}/globals/${seg(o.global)}/live-preview`;
  if (o.collection && o.id) return `${base}/${seg(o.collection)}/${seg(o.id)}/live-preview`;
  throw new Error("live preview needs a global, or a collection and an id");
}

/**
 * The document as it would read with `data` saved over it, from
 * `POST {apiRoute}/{collection}/{id}/live-preview` (or `/globals/{slug}/live-preview`).
 * Throws `LivePreviewError` for an error status, and the abort error when `signal` aborts.
 */
export async function mergeData<T extends Doc = Doc>(o: MergeDataOptions): Promise<T> {
  const send = o.requestHandler ?? fetch;
  const res = await send(routeOf(o), {
    method: "POST",
    headers: { authorization: `Bearer ${o.token}`, "content-type": "application/json" },
    body: JSON.stringify(o.depth === undefined ? { data: o.data } : { data: o.data, depth: o.depth }),
    credentials: "omit",
    signal: o.signal,
  });
  if (!res.ok) throw new LivePreviewError(res.status);
  return (await res.json()) as T;
}

/** What `subscribe` returns; hand it to `unsubscribe`. */
export type Subscription = () => void;

/**
 * Listens for the admin at `serverURL` and calls `callback` with each change merged by the
 * server. A change that arrives before a token waits for one; a 401 waits for the next.
 * Changes are debounced, and a newer one aborts the request still in flight. The token is
 * kept in this closure only.
 */
export function subscribe<T extends Doc = Doc>(o: SubscribeOptions<T>): Subscription {
  let token: string | undefined;
  let latest: LivePreviewMessage | undefined;
  // `latest` hasn't been answered yet.
  let pending = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let inFlight: AbortController | undefined;

  const send = async () => {
    timer = undefined;
    if (!token || !latest || !pending) return;
    const used = token;
    const controller = new AbortController();
    inFlight = controller;
    try {
      const data = await mergeData<T>({
        serverURL: o.serverURL,
        apiRoute: o.apiRoute,
        token: used,
        collection: latest.collection,
        global: latest.global,
        id: latest.id,
        data: latest.data,
        depth: o.depth,
        signal: controller.signal,
        requestHandler: o.requestHandler,
      });
      if (controller.signal.aborted) return;
      pending = false;
      o.callback(data);
    } catch (e) {
      if (controller.signal.aborted) return;
      if (e instanceof LivePreviewError && e.status === 401) {
        // Ended. A token that came while this was in flight gets a try at once.
        if (token === used) token = undefined;
        else schedule(0);
        return;
      }
      // Any other failure leaves the last answer on the page until the next change.
      pending = false;
    } finally {
      if (inFlight === controller) inFlight = undefined;
    }
  };

  const schedule = (ms: number) => {
    clearTimeout(timer);
    timer = setTimeout(send, ms);
  };

  const listener = (event: MessageEvent) => {
    if (isLivePreviewEvent(event, o.serverURL)) {
      latest = event.data;
      pending = true;
      inFlight?.abort();
      if (token) schedule(DEBOUNCE_MS);
    } else if (isTokenEvent(event, o.serverURL)) {
      token = event.data.token;
      if (pending && !inFlight) schedule(0);
    }
  };

  window.addEventListener("message", listener);
  ready(o.serverURL);
  return () => {
    window.removeEventListener("message", listener);
    clearTimeout(timer);
    inFlight?.abort();
    token = undefined;
  };
}

/** Stops a subscription: no more messages, timers or requests. */
export function unsubscribe(subscription: Subscription): void {
  subscription();
}
