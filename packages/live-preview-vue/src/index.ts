import { computed, onMounted, shallowRef, toValue, watch } from "vue";
import type { ComputedRef, MaybeRefOrGetter } from "vue";
import { subscribe, unsubscribe } from "@tachyoncms/live-preview";
import type { Doc, RequestHandler } from "@tachyoncms/live-preview";

export interface UseLivePreviewOptions<T extends Doc> {
  /** The origin the admin and the API are served from, such as `https://cms.example.com`. */
  serverURL: MaybeRefOrGetter<string>;
  /**
   * The document as your page rendered it, shown until the first change comes back. Pass a
   * getter, such as `() => props.post`, to follow a prop.
   */
  initialData: MaybeRefOrGetter<T>;
  /** How deep to populate links, 0 to 5. The server's default is 1. */
  depth?: MaybeRefOrGetter<number | undefined>;
  /** The API's path on `serverURL`, starting with `/`. Defaults to `/api`. */
  apiRoute?: MaybeRefOrGetter<string | undefined>;
  requestHandler?: RequestHandler;
  /** Called when a change can't be merged; see `subscribe` in `@tachyoncms/live-preview`. */
  onError?: (error: unknown) => void;
}

/**
 * The document with the admin's unsaved changes merged in, for a component's `setup`.
 * Until the first merged answer arrives, `data` is `initialData` and `isLoading` is true;
 * on a page the admin doesn't embed or open, `isLoading` turns false once mounted, since no
 * answer will come. Listens from mount to unmount, and subscribes again when `serverURL`,
 * `depth` or `apiRoute` changes.
 */
export function useLivePreview<T extends Doc>(
  options: UseLivePreviewOptions<T>,
): { data: ComputedRef<T>; isLoading: ComputedRef<boolean> } {
  const merged = shallowRef<T | undefined>(undefined);
  const inAdmin = shallowRef(true);
  onMounted(() => {
    inAdmin.value = !!window.opener || window.parent !== window;
    // Made in a lifecycle hook, the watcher is stopped on unmount, which runs onCleanup.
    watch(
      () => [toValue(options.serverURL), toValue(options.depth), toValue(options.apiRoute)] as const,
      ([serverURL, depth, apiRoute], _, onCleanup) => {
        const sub = subscribe<T>({
          serverURL,
          depth,
          apiRoute,
          requestHandler: options.requestHandler,
          onError: options.onError,
          callback: (next) => {
            merged.value = next;
          },
        });
        onCleanup(() => unsubscribe(sub));
      },
      { immediate: true },
    );
  });

  return {
    data: computed(() => merged.value ?? toValue(options.initialData)),
    isLoading: computed(() => merged.value === undefined && inAdmin.value),
  };
}
