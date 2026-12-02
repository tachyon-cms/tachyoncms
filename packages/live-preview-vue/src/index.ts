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
 * Until a merged answer for `initialData`'s `id` arrives, `data` is `initialData` and
 * `isLoading` is true. With no `id` in `initialData`, every answer counts. On a page with no
 * parent frame and no opener, nothing listens and `isLoading` turns false once mounted,
 * since no answer will come. Any frame or opener counts, not only the admin's; messages
 * still count only from `serverURL`'s origin and that window. Listens from mount to
 * unmount, and subscribes again when the value of `serverURL`, `depth` or `apiRoute`
 * changes. Never throws: a bad `serverURL` or `apiRoute` in a frame or opened window goes
 * to `onError`, or `console.error` without one, once per mount and per change of those
 * options, and nothing listens.
 */
export function useLivePreview<T extends Doc>(
  options: UseLivePreviewOptions<T>,
): { data: ComputedRef<T>; isLoading: ComputedRef<boolean> } {
  const merged = shallowRef<T | undefined>(undefined);
  const listening = shallowRef(true);
  onMounted(() => {
    // A public page never validates, so a bad option can't take it down.
    if (!window.opener && window.parent === window) {
      listening.value = false;
      return;
    }
    // Made in a lifecycle hook, the watcher is stopped on unmount, which runs onCleanup.
    // One source per option, compared by value, so an equal value doesn't subscribe again.
    watch(
      [() => toValue(options.serverURL), () => toValue(options.depth), () => toValue(options.apiRoute)],
      ([serverURL, depth, apiRoute], old, onCleanup) => {
        // Another admin's answer is no answer here.
        if (serverURL !== old?.[0]) merged.value = undefined;
        try {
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
          listening.value = true;
        } catch (e) {
          (options.onError ?? console.error)(e);
          listening.value = false;
        }
      },
      { immediate: true },
    );
  });

  // Only an answer for this document: a router that keeps the component mounted passes the
  // next document's `initialData`. With no id in `initialData` (a global before its first
  // save, or a query that leaves `id` out) there's nothing to compare.
  const live = computed(() => {
    const m = merged.value;
    const id = toValue(options.initialData)?.id;
    return m && (id === undefined || m.id === id) ? m : undefined;
  });
  return {
    data: computed(() => live.value ?? toValue(options.initialData)),
    isLoading: computed(() => live.value === undefined && listening.value),
  };
}
