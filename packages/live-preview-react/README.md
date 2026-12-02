# @tachyoncms/live-preview-react

React bindings for TachyonCMS live preview: your page redraws with the admin's unsaved changes as they're typed. Built on [`@tachyoncms/live-preview`](https://www.npmjs.com/package/@tachyoncms/live-preview), which says how messages and tokens are handled.

```bash
npm install @tachyoncms/live-preview-react
```

## `useLivePreview`

Pass the document as your page first rendered it. You get back the merged one:

```tsx
"use client";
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

Until the first change comes back, `data` is `initialData`, the latest one you passed, so a router that keeps the component mounted while you move from one post to the next still shows the right one. Once a change has come back, `data` is the server's answer and a new `initialData` no longer replaces it; that keeps an inline object, new on every render, from wiping out what's being typed.

`isLoading` is `true` until that first answer. On a page the admin doesn't frame or open, nothing will ever answer, so it turns `false` as soon as the component mounts.

Options: `serverURL` (an origin, no path), `initialData`, `depth?`, `apiRoute?` (default `/api`), `requestHandler?` (replaces `fetch`), `onError?` (each change that couldn't be merged; see the core package). Changing `serverURL`, `depth` or `apiRoute` subscribes again.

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
