# @tachyoncms/live-preview-vue

A Vue composable for TachyonCMS live preview: your page redraws with the admin's unsaved changes as they're typed. Built on [`@tachyoncms/live-preview`](https://www.npmjs.com/package/@tachyoncms/live-preview), which says how messages and tokens are handled.

```bash
npm install @tachyoncms/live-preview-vue
```

Call it in `setup` with the document as your page rendered it. A getter follows the prop:

```vue
<script setup>
import { useLivePreview } from "@tachyoncms/live-preview-vue";

const props = defineProps(["post"]);
const { data, isLoading } = useLivePreview({
  serverURL: "https://cms.example.com",
  initialData: () => props.post,
  depth: 1,
});
</script>

<template>
  <h1>{{ data.title }}</h1>
</template>
```

`data` and `isLoading` are read-only refs. Until a change comes back, `data` is `initialData`, and `isLoading` is `true`. After that, `data` is the server's answer for as long as `initialData` has the same `id`. Move to a post with another `id` while the component stays mounted, and you see that post's `initialData` again. If `initialData` has no `id` (a global before its first save, or a query that leaves `id` out), every answer shows. Change `serverURL` and the old admin's answer goes too. On a page with no parent frame and no opener, nothing will ever answer, so `isLoading` turns `false` once mounted. It listens in any frame or opened window, since it can't tell the admin from anyone else who frames your page; messages still count only from `serverURL`'s origin and that window, so elsewhere it stays on `initialData` with `isLoading` `true`.

On such a page it doesn't listen and doesn't check its options, so a missing `serverURL` in a production build can't break your public pages. In a frame or an opened window, a bad `serverURL` or `apiRoute` goes to `onError`, or to `console.error` if you passed none, once for each mount and again whenever one of those options changes.

It listens from mount to unmount. `serverURL`, `initialData`, `depth` and `apiRoute` each take a value, a ref or a getter. When the value of `serverURL`, `depth` or `apiRoute` changes, it subscribes again; a getter that returns the same value doesn't. Options: `serverURL` (an origin, no path), `initialData`, `depth?`, `apiRoute?` (default `/api`), `requestHandler?` (replaces `fetch`), `onError?` (each change that couldn't be merged, or a bad option; see the core package).

Vue 3.3 or later is a peer dependency.

## License

MIT
