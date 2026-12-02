import { onMounted, onUnmounted, shallowRef } from "vue";
import type { ShallowRef } from "vue";
import { subscribe, unsubscribe } from "@tachyoncms/live-preview";
import type { Doc, RequestHandler, Subscription } from "@tachyoncms/live-preview";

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
 * The document with the admin's unsaved changes merged in, for a component's `setup`.
 * `isLoading` is true until the first merged answer arrives; until then `data` is
 * `initialData`. Listens from mount to unmount.
 */
export function useLivePreview<T extends Doc>(
  options: UseLivePreviewOptions<T>,
): { data: ShallowRef<T>; isLoading: ShallowRef<boolean> } {
  const data = shallowRef(options.initialData) as ShallowRef<T>;
  const isLoading = shallowRef(true);
  let sub: Subscription | undefined;

  onMounted(() => {
    sub = subscribe<T>({
      serverURL: options.serverURL,
      depth: options.depth,
      apiRoute: options.apiRoute,
      requestHandler: options.requestHandler,
      callback: (next) => {
        data.value = next;
        isLoading.value = false;
      },
    });
  });
  onUnmounted(() => {
    if (sub) unsubscribe(sub);
  });

  return { data, isLoading };
}
