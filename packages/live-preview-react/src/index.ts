import { useEffect, useRef, useState } from "react";
import { isDocumentEvent, originOf, subscribe, unsubscribe } from "@tachyoncms/live-preview";
import type { Doc, RequestHandler, Subscription } from "@tachyoncms/live-preview";

export interface UseLivePreviewOptions<T extends Doc> {
  /** The origin the admin and the API are served from, such as `https://cms.example.com`. */
  serverURL: string;
  /** The document as your page rendered it, shown until the first change comes back. */
  initialData: T;
  /** How deep to populate links, 0 to 5. The server's default is 1. */
  depth?: number;
  /** The API's path on `serverURL`, starting with `/`. Defaults to `/api`. */
  apiRoute?: string;
  requestHandler?: RequestHandler;
  /** Called when a change can't be merged; see `subscribe` in `@tachyoncms/live-preview`. */
  onError?: (error: unknown) => void;
}

/** True when the admin could be talking to this page: something frames or opened it. */
const inAdmin = () => !!window.opener || window.parent !== window;

/**
 * The document with the admin's unsaved changes merged in. Until a merged answer for
 * `initialData`'s `id` arrives, `data` is `initialData` (the latest one passed) and
 * `isLoading` is true. With no `id` in `initialData`, every answer counts. On a page with no
 * parent frame and no opener, nothing listens and `isLoading` turns false once mounted,
 * since no answer will come. Any frame or opener counts, not only the admin's; messages
 * still count only from `serverURL`'s origin and that window. A change of `serverURL`,
 * `depth` or `apiRoute` subscribes again. Never throws: a bad `serverURL` or `apiRoute` in
 * a frame or opened window goes to `onError`, or `console.error` without one, once per mount
 * and per change of those options (twice under
 * StrictMode in development, which mounts twice), and nothing listens.
 */
export function useLivePreview<T extends Doc>(
  options: UseLivePreviewOptions<T>,
): { data: T; isLoading: boolean } {
  const { serverURL, initialData, depth, apiRoute } = options;
  // The merged answer, and the admin it came from. It outlives a new `initialData` with the
  // same id, which an inline object gives on every render; until it comes, the latest
  // `initialData` shows.
  const [merged, setMerged] = useState<{ from: string; doc: T } | undefined>(undefined);
  const [listening, setListening] = useState(true);
  // The latest handlers, so inline functions don't subscribe again on every render.
  const handlers = useRef({ request: options.requestHandler, error: options.onError });
  useEffect(() => {
    handlers.current = { request: options.requestHandler, error: options.onError };
  });

  useEffect(() => {
    // Another admin's answer is no answer here.
    setMerged((m) => (m?.from === serverURL ? m : undefined));
    // A public page never validates, so a bad option can't take it down.
    if (!inAdmin()) {
      setListening(false);
      return;
    }
    let sub: Subscription;
    try {
      sub = subscribe<T>({
        serverURL,
        depth,
        apiRoute,
        requestHandler: (url, init) => (handlers.current.request ?? fetch)(url, init),
        onError: (e) => handlers.current.error?.(e),
        callback: (doc) => setMerged({ from: serverURL, doc }),
      });
    } catch (e) {
      (handlers.current.error ?? console.error)(e);
      setListening(false);
      return;
    }
    setListening(true);
    return () => unsubscribe(sub);
  }, [serverURL, depth, apiRoute]);

  // Only an answer for this document, from this admin: a router that keeps the component
  // mounted passes the next document's `initialData`. With no id in `initialData` (a global
  // before its first save, or a query that leaves `id` out) there's nothing to compare.
  const live =
    merged && merged.from === serverURL && (initialData?.id === undefined || merged.doc.id === initialData?.id)
      ? merged.doc
      : undefined;
  return { data: live ?? initialData, isLoading: live === undefined && listening };
}

export interface RefreshRouteOnSaveProps {
  /** Where the admin is served. Events from any other origin are ignored. */
  serverURL: string;
  /** Re-fetches the page's data, such as your router's refresh. */
  refresh: () => void;
}

/**
 * For pages that read drafts on the server: calls `refresh` after each create, save,
 * autosave, publish and delete in the admin. Renders nothing. On a page with no parent
 * frame and no opener it doesn't listen; a bad `serverURL` in a frame or opened window goes
 * to `console.error` once per mount and per change of `serverURL`.
 */
export function RefreshRouteOnSave({ serverURL, refresh }: RefreshRouteOnSaveProps): null {
  const latest = useRef(refresh);
  useEffect(() => {
    latest.current = refresh;
  });
  useEffect(() => {
    if (!inAdmin()) return;
    try {
      originOf(serverURL);
    } catch (e) {
      console.error(e);
      return;
    }
    const listener = (event: MessageEvent) => {
      if (isDocumentEvent(event, serverURL)) latest.current();
    };
    window.addEventListener("message", listener);
    return () => window.removeEventListener("message", listener);
  }, [serverURL]);
  return null;
}
