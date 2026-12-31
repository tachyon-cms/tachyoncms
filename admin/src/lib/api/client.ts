import { t } from "#lib/i18n/t.ts";
import { ApiError, networkError, toApiError } from "./errors.ts";
import { noteFailure, noteRead } from "./watch.ts";
import { encodeQuery, type Query } from "./where.ts";

type Options = {
  query?: Query;
  json?: unknown;
  form?: FormData;
  /** A function is read at each send, so a write held over a re-sign-in goes with the lock
   * token current then, not the one it started with. */
  headers?: Record<string, string> | (() => Record<string, string> | Promise<Record<string, string>>);
  signal?: AbortSignal;
  /** Milliseconds one send may take, then it fails as a lost connection. A caller's `signal`
   * still cancels it. */
  timeout?: number;
};

const withQuery = (path: string, query?: Query) => {
  const qs = query ? encodeQuery(query) : "";
  return qs ? `${path}?${qs}` : path;
};

let writesBlocked = false;
let failed: (e: ApiError, path: string) => void = () => {};

/** Calls `cb` with every error answer the API gives, before the caller sees it. */
export function onFailure(cb: (e: ApiError, path: string) => void): void {
  failed = cb;
}

/** Another account took over this tab: from now on until the page reloads, no write leaves it,
 * so nothing typed for one user is saved as another. */
export function blockWrites(): void {
  writesBlocked = true;
}

const blocked = (method: string) =>
  writesBlocked && method.toUpperCase() !== "GET"
    ? new ApiError({ status: 401, title: t("session.dropped") })
    : undefined;

/** Calls the API with the session cookie. Throws `ApiError` on any non-2xx answer or none. */
export async function request<T>(method: string, path: string, opts: Options = {}): Promise<T> {
  const refused = blocked(method);
  if (refused) throw refused;
  const headers = new Headers(typeof opts.headers === "function" ? await opts.headers() : opts.headers);
  // The session is the HttpOnly cookie; a token never travels from here.
  headers.delete("authorization");
  let body: BodyInit | undefined = opts.form;
  if (opts.json !== undefined) {
    headers.set("content-type", "application/json");
    body = JSON.stringify(opts.json);
  }
  const send = async () => {
    // A send past its timeout is aborted as a lost connection, not as a cancel; the caller's
    // signal goes on cancelling it. One controller for both, by hand: AbortSignal.any is too new.
    const timer = opts.timeout ? new AbortController() : undefined;
    let timedOut = false;
    const late =
      timer &&
      setTimeout(() => {
        timedOut = true;
        timer.abort(new DOMException("The request timed out.", "TimeoutError"));
      }, opts.timeout);
    const cancel = () => timer?.abort(opts.signal?.reason);
    if (timer && opts.signal?.aborted) cancel();
    else if (timer) opts.signal?.addEventListener("abort", cancel, { once: true });
    try {
      const res = await fetch(withQuery(path, opts.query), {
        method,
        headers,
        body,
        signal: timer?.signal ?? opts.signal,
        credentials: "same-origin",
        redirect: "error",
      });
      return { res, text: await res.text() };
    } catch (e) {
      // Ours, however the browser words it (some reject a reasoned abort as a plain AbortError).
      if (timedOut) throw networkError();
      if (e instanceof DOMException && e.name === "AbortError") throw e;
      throw networkError();
    } finally {
      clearTimeout(late);
      opts.signal?.removeEventListener("abort", cancel);
    }
  };
  let { res, text } = await send();
  // A busy or starting server says when to come back. A read is safe to send again, so it's
  // tried once more before anyone is told; a write never is.
  const wait = method.toUpperCase() === "GET" ? retryIn(res) : undefined;
  if (wait !== undefined) {
    await sleep(wait, opts.signal);
    ({ res, text } = await send());
  }
  return answer(method, path, res.status, (n) => res.headers.get(n), text);
}

/** The longest Retry-After a read waits out by itself, in seconds. */
const MAX_RETRY_WAIT = 5;

/** A 503's Retry-After, when it's whole seconds no longer than `MAX_RETRY_WAIT`. */
function retryIn(res: Response): number | undefined {
  const value = res.headers.get("retry-after");
  if (res.status !== 503 || value === null || !/^\d+$/.test(value.trim())) return undefined;
  const seconds = Number(value);
  return seconds <= MAX_RETRY_WAIT ? seconds : undefined;
}

function sleep(seconds: number, signal?: AbortSignal): Promise<void> {
  return new Promise((resolve, reject) => {
    const stop = () => {
      clearTimeout(timer);
      reject(new DOMException("The request was cancelled.", "AbortError"));
    };
    if (signal?.aborted) return stop();
    const timer = setTimeout(() => {
      signal?.removeEventListener("abort", stop);
      resolve();
    }, seconds * 1000);
    signal?.addEventListener("abort", stop, { once: true });
  });
}

function answer<T>(method: string, path: string, status: number, header: (name: string) => string | null, text: string): T {
  if (status < 200 || status > 299) {
    noteFailure(status, path);
    const e = toApiError(status, header, text);
    failed(e, path);
    throw e;
  }
  let body: T;
  try {
    body = text ? JSON.parse(text) : undefined;
  } catch {
    throw new ApiError({ status, title: t("errors.badAnswer"), requestId: header("x-request-id") ?? undefined });
  }
  if (method === "GET") noteRead(path);
  return body;
}

const aborted = () => new DOMException("The upload was cancelled.", "AbortError");

/** Sends `form` (a POST, or a PATCH replacing a file) with upload progress, which fetch can't report. */
export function upload<T>(
  path: string,
  form: FormData,
  onProgress: (loaded: number, total: number) => void,
  signal?: AbortSignal,
  { method = "POST", headers = {} }: { method?: string; headers?: Record<string, string> } = {},
): Promise<T> {
  return new Promise((resolve, reject) => {
    // An XHR aborted before send() fires no abort event, so it would never settle.
    if (signal?.aborted) return reject(aborted());
    const refused = blocked(method);
    if (refused) return reject(refused);
    const xhr = new XMLHttpRequest();
    xhr.open(method, path);
    for (const [k, v] of Object.entries(headers)) xhr.setRequestHeader(k, v);
    // `load` too: a small body can be sent whole without a progress event.
    xhr.upload.onprogress = xhr.upload.onload = (e) => onProgress(e.loaded, e.total);
    xhr.onload = () => {
      try {
        resolve(answer<T>(method, path, xhr.status, (n) => xhr.getResponseHeader(n), xhr.responseText));
      } catch (e) {
        reject(e);
      }
    };
    xhr.onerror = () => reject(networkError());
    xhr.onabort = () => reject(aborted());
    signal?.addEventListener("abort", () => xhr.abort(), { once: true });
    xhr.send(form);
  });
}
