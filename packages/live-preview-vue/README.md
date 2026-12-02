# @tachyoncms/live-preview-vue

A Vue composable for TachyonCMS live preview: your page redraws with the admin's unsaved changes as they're typed. Built on [`@tachyoncms/live-preview`](https://www.npmjs.com/package/@tachyoncms/live-preview), which says how messages and tokens are handled.

```bash
npm install @tachyoncms/live-preview-vue
```

Call it in `setup` with the document as your page first rendered it:

```vue
<script setup>
import { useLivePreview } from "@tachyoncms/live-preview-vue";

const props = defineProps(["post"]);
const { data, isLoading } = useLivePreview({
  serverURL: "https://cms.example.com",
  initialData: props.post,
  depth: 1,
});
</script>

<template>
  <h1>{{ data.title }}</h1>
</template>
```

`data` and `isLoading` are refs. `data` holds `initialData` until the first change comes back, and `isLoading` is `true` until then. It listens from mount to unmount. Options: `serverURL`, `initialData`, `depth?`, `apiRoute?` (default `/api`), `requestHandler?` (replaces `fetch`).

Vue 3.3 or later is a peer dependency.

## License

MIT
