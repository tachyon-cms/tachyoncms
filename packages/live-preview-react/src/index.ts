import { useEffect, useRef, useState } from "react";
import { isDocumentEvent, subscribe, unsubscribe } from "@tachyoncms/live-preview";
import type { Doc, RequestHandler } from "@tachyoncms/live-preview";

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

/**
 * The document with the admin's unsaved changes merged in. Until the first merged answer
 * arrives, `data` is `initialData` (the latest one passed) and `isLoading` is true; on a
 * page the admin doesn't embed or open, `isLoading` turns false once mounted, since no
 * answer will come. A change of `serverURL`, `depth` or `apiRoute` subscribes again.
 */
export function useLivePreview<T extends Doc>(
  options: UseLivePreviewOptions<T>,
): { data: T; isLoading: boolean } {
  const { serverURL, initialData, depth, apiRoute } = options;
  // The merged answer. It outlives a new `initialData`, which an inline object gives on
  // every render; until it comes, the latest `initialData` shows.
  const [merged, setMerged] = useState<T | undefined>(undefined);
  const [inAdmin, setInAdmin] = useState(true);
  // The latest handlers, so inline functions don't subscribe again on every render.
  const handlers = useRef({ request: options.requestHandler, error: options.onError });
  useEffect(() => {
    handlers.current = { request: options.requestHandler, error: options.onError };
  });

  useEffect(() => {
    setInAdmin(!!window.opener || window.parent !== window);
    const sub = subscribe<T>({
      serverURL,
      depth,
      apiRoute,
      requestHandler: (url, init) => (handlers.current.request ?? fetch)(url, init),
      onError: (e) => handlers.current.error?.(e),
      callback: setMerged,
    });
    return () => unsubscribe(sub);
  }, [serverURL, depth, apiRoute]);

  return { data: merged ?? initialData, isLoading: merged === undefined && inAdmin };
}

export interface RefreshRouteOnSaveProps {
  /** Where the admin is served. Events from any other origin are ignored. */
  serverURL: string;
  /** Re-fetches the page's data, such as your router's refresh. */
  refresh: () => void;
}

/**
 * For pages that read drafts on the server: calls `refresh` after each save, autosave and
 * publish in the admin. Renders nothing.
 */
export function RefreshRouteOnSave({ serverURL, refresh }: RefreshRouteOnSaveProps): null {
  const latest = useRef(refresh);
  useEffect(() => {
    latest.current = refresh;
  });
  useEffect(() => {
    const listener = (event: MessageEvent) => {
      if (isDocumentEvent(event, serverURL)) latest.current();
    };
    window.addEventListener("message", listener);
    return () => window.removeEventListener("message", listener);
  }, [serverURL]);
  return null;
}
