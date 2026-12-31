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

/** Sent after each create, save, autosave, publish and delete. */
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
  /**
   * The origin the admin and the API are served from, such as `https://cms.example.com`.
   * `http:` or `https:`, with no path: put a path prefix in `apiRoute`.
   */
  serverURL: string;
  /** How deep to populate links, 0 to 5. The server's default is 1. */
  depth?: number;
  /** The API's path on `serverURL`, starting with `/`. Defaults to `/api`. */
  apiRoute?: string;
  requestHandler?: RequestHandler;
  /**
   * Called when a change can't be merged: a refused request other than a 401 (which only
   * means the token ended) or a 429 or 503 (which mean wait and try again), a network or
   * CORS failure, or a message naming no document. The page keeps its last answer.
   */
  onError?: (error: unknown) => void;
}

export interface MergeDataOptions {
  /** As in `subscribe`: an `http:` or `https:` origin, with no path. */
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

/**
 * A live preview request the server refused. `status` 401 means the token has ended; 429 and
 * 503 mean wait `retryAfter` seconds (from `Retry-After`, when the answer had a readable one).
 */
export class LivePreviewError extends Error {
  constructor(
    readonly status: number,
    readonly retryAfter?: number,
  ) {
    super(`live preview request failed with ${status}`);
    this.name = "LivePreviewError";
  }
}

/** How long a burst of changes waits before one request goes out. */
const DEBOUNCE_MS = 100;
/** The wait after a 429 or 503 with no readable `Retry-After`. */
const DEFAULT_WAIT_MS = 5_000;
/** The longest wait after a 429 or 503: an editor typing shouldn't stare at a stale page. */
const MAX_WAIT_MS = 60_000;

/** `Retry-After` in seconds, either form; undefined when it's missing or unreadable. */
function retryAfter(res: Response): number | undefined {
  const value = res.headers.get("retry-after")?.trim();
  if (!value) return undefined;
  if (/^\d+$/.test(value)) return Number(value);
  const at = Date.parse(value);
  return Number.isNaN(at) ? undefined : Math.max(0, Math.ceil((at - Date.now()) / 1000));
}

/** How long to wait after `e`, bounded; undefined unless it asks the client to slow down. */
function backoffOf(e: unknown): number | undefined {
  if (!(e instanceof LivePreviewError) || (e.status !== 429 && e.status !== 503)) return undefined;
  if (e.retryAfter === undefined) return DEFAULT_WAIT_MS;
  return Math.min(Math.max(e.retryAfter * 1000, 1_000), MAX_WAIT_MS);
}

/**
 * `serverURL` as a browser writes `event.origin`: scheme, host and port. Throws unless it's
 * an absolute `http:` or `https:` URL with no path, query or fragment (a trailing slash is
 * fine), so a typo can't match the opaque origin `"null"` or send requests to a wrong path.
 */
export function originOf(serverURL: string): string {
  let url: URL;
  try {
    url = new URL(serverURL);
  } catch {
    throw new TypeError(`serverURL must be an absolute URL, not ${JSON.stringify(serverURL)}`);
  }
  if (url.protocol !== "http:" && url.protocol !== "https:") {
    throw new TypeError(`serverURL must be http: or https:, not ${JSON.stringify(serverURL)}`);
  }
  if (url.pathname !== "/" || url.search || url.hash || url.username || url.password) {
    throw new TypeError(
      `serverURL must be an origin with no path, not ${JSON.stringify(serverURL)}; put a path prefix in apiRoute`,
    );
  }
  return url.origin;
}

/** The admin that embeds or opened this page, or null when nothing did. */
function adminWindow(): Window | null {
  if (window.opener) return window.opener as Window;
  return window.parent && window.parent !== window ? window.parent : null;
}

function isObject(v: unknown): v is Record<string, unknown> {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}

function fromServer(event: MessageEvent, serverURL: string): boolean {
  return (
    event.origin === originOf(serverURL) &&
    // Another window on the admin's origin (an uploaded HTML file, say) isn't the admin.
    event.source !== null &&
    event.source === adminWindow() &&
    isObject(event.data)
  );
}

/**
 * A form change from the admin at `serverURL`. False for a message from any other origin, or
 * from any window but the one that embeds or opened this page.
 */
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

/** A create, save, autosave, publish or delete from the admin at `serverURL`. */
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
  const origin = originOf(serverURL);
  adminWindow()?.postMessage({ type: "tachyon-live-preview", ready: true }, origin);
}

/**
 * A slug or id as one path segment. Only a string: `.` and `..` would climb out of the
 * route, and an array such as `[".."]` would get past that check.
 */
function segment(s: unknown): string {
  if (typeof s !== "string" || s === "." || s === "..") {
    throw new Error(`live preview can't route to ${JSON.stringify(s)}`);
  }
  return encodeURIComponent(s);
}

/**
 * `apiRoute` with no trailing slash. Throws unless it's a path starting with one `/`, with no
 * backslash or control character: a URL parser reads `/\evil.example.com` as
 * `//evil.example.com`, and drops a tab or newline, so `/\t/evil.example.com` reads the same.
 */
function apiBase(apiRoute = "/api"): string {
  if (!apiRoute.startsWith("/") || apiRoute.startsWith("//") || /[\\\x00-\x1f\x7f]/.test(apiRoute)) {
    throw new TypeError(`apiRoute must be a path starting with one /, not ${JSON.stringify(apiRoute)}`);
  }
  return apiRoute.replace(/\/+$/, "");
}

/** The live preview route for a document or a global, always on `serverURL`'s origin. */
function routeOf(o: MergeDataOptions): string {
  const origin = originOf(o.serverURL);
  const base = apiBase(o.apiRoute);
  let path: string;
  if (o.global) path = `${base}/globals/${segment(o.global)}/live-preview`;
  else if (o.collection && o.id) path = `${base}/${segment(o.collection)}/${segment(o.id)}/live-preview`;
  else throw new Error("live preview needs a global, or a collection and an id");
  const url = new URL(path, origin);
  // The token and the draft go nowhere but the server.
  if (url.origin !== origin) throw new Error(`live preview route left ${origin}: ${url.origin}`);
  return url.href;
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
    // The route never redirects; following one would re-send the draft elsewhere.
    redirect: "error",
    signal: o.signal,
  });
  if (!res.ok) throw new LivePreviewError(res.status, retryAfter(res));
  return (await res.json()) as T;
}

/** What `subscribe` returns; hand it to `unsubscribe`. */
export type Subscription = () => void;

/**
 * Listens for the admin at `serverURL` and calls `callback` with each change merged by the
 * server. A change that arrives before a token waits for one; a 401 waits for the next; a 429
 * or 503 sends the latest change again once `Retry-After` has passed (at most a minute).
 * Once there's a token, changes are debounced, and a newer one aborts the request still in flight. The token is
 * kept in this closure only. Throws at once if `serverURL` isn't an `http:` or `https:`
 * origin, or `apiRoute` isn't a path.
 */
export function subscribe<T extends Doc = Doc>(o: SubscribeOptions<T>): Subscription {
  originOf(o.serverURL);
  apiBase(o.apiRoute);
  let token: string | undefined;
  let latest: LivePreviewMessage | undefined;
  // `latest` hasn't been answered yet.
  let pending = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let inFlight: AbortController | undefined;
  // No request goes out before this time (ms since the epoch): the server asked us to wait.
  let notBefore = 0;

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
      const wait = backoffOf(e);
      if (wait !== undefined) {
        // Too many requests, or the server is busy: the latest change goes again after the wait,
        // plus up to half a second more so editors refused together don't all return together.
        notBefore = Date.now() + wait + Math.random() * Math.min(wait, 1_000) * 0.5;
        schedule(0);
        return;
      }
      // Any other failure leaves the last answer on the page until the next change.
      pending = false;
      o.onError?.(e);
    } finally {
      if (inFlight === controller) inFlight = undefined;
    }
  };

  const schedule = (ms: number) => {
    clearTimeout(timer);
    timer = setTimeout(send, Math.max(ms, notBefore - Date.now()));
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
