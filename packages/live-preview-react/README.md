# @tachyoncms/live-preview-react

React bindings for TachyonCMS live preview: your page redraws with the admin's unsaved changes as they're typed. Built on [`@tachyoncms/live-preview`](https://www.npmjs.com/package/@tachyoncms/live-preview), which says how messages and tokens are handled.

```bash
npm install @tachyoncms/live-preview-react
```

## `useLivePreview`

Pass the document as your page first rendered it. You get back the merged one:

```tsx
import { useLivePreview } from "@tachyoncms/live-preview-react";

export function Post({ post }) {
  const { data, isLoading } = useLivePreview({
    serverURL: "https://cms.example.com",
    initialData: post,
    depth: 1,
  });
  return <h1>{data.title}</h1>;
}
```

`data` is `initialData` until the first change comes back, and `isLoading` is `true` until then. Options: `serverURL`, `initialData`, `depth?`, `apiRoute?` (default `/api`), `requestHandler?` (replaces `fetch`).

## `RefreshRouteOnSave`

If your server reads drafts itself, with a `read:drafts` key, render this and it calls `refresh` after each save, autosave or publish in the admin. Events from any origin but `serverURL`'s are ignored.

```tsx
"use client";
import { RefreshRouteOnSave } from "@tachyoncms/live-preview-react";
import { useRouter } from "next/navigation";

export function Refresh() {
  const router = useRouter();
  return <RefreshRouteOnSave serverURL="https://cms.example.com" refresh={() => router.refresh()} />;
}
```

React 18 or later is a peer dependency.

## License

MIT
