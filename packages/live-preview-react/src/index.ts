import { useEffect, useRef, useState } from "react";
import { isDocumentEvent, subscribe, unsubscribe } from "@tachyoncms/live-preview";
import type { Doc, RequestHandler } from "@tachyoncms/live-preview";

export interface UseLivePreviewOptions<T extends Doc> {
  /** Where the admin and the API are served, such as `https://cms.example.com`. */
  serverURL: string;
  /** The document as your page first rendered it, shown until the first change. */
  initialData: T;
  /** How deep to populate links, 0 to 5. The server's default is 1. */
  depth?: number;
  /** The API's path on `serverURL`. Defaults to `/api`. */
  apiRoute?: string;
  requestHandler?: RequestHandler;
}

/**
 * The document with the admin's unsaved changes merged in. `isLoading` is true until the
 * first merged answer arrives; until then `data` is `initialData`.
 */
export function useLivePreview<T extends Doc>(
  options: UseLivePreviewOptions<T>,
): { data: T; isLoading: boolean } {
  const { serverURL, initialData, depth, apiRoute } = options;
  const [state, setState] = useState({ data: initialData, isLoading: true });
  // The latest handler, so an inline function doesn't subscribe again on every render.
  const handler = useRef(options.requestHandler);
  handler.current = options.requestHandler;

  useEffect(() => {
    const sub = subscribe<T>({
      serverURL,
      depth,
      apiRoute,
      requestHandler: (url, init) => (handler.current ?? fetch)(url, init),
      callback: (data) => setState({ data, isLoading: false }),
    });
    return () => unsubscribe(sub);
  }, [serverURL, depth, apiRoute]);

  return state;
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
  latest.current = refresh;
  useEffect(() => {
    const listener = (event: MessageEvent) => {
      if (isDocumentEvent(event, serverURL)) latest.current();
    };
    window.addEventListener("message", listener);
    return () => window.removeEventListener("message", listener);
  }, [serverURL]);
  return null;
}
