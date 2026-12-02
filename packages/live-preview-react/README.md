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

export function Post({ post }: { post: { id: string; title: string } }) {
  const { data, isLoading } = useLivePreview({
    serverURL: "https://cms.example.com",
    initialData: post,
    depth: 1,
  });
  return <h1>{data.title}</h1>;
}
```

Until a change comes back, `data` is `initialData`, the latest one you passed. Once one has, `data` is the server's answer for as long as `initialData` has the same `id`, so an inline object, new on every render, doesn't wipe out what's being typed. Move to a post with another `id` on a router that keeps the component mounted, and you see that post's `initialData` again. If `initialData` has no `id` (a global before its first save, or a query that leaves `id` out), every answer shows. Change `serverURL` and the old admin's answer goes too.

`isLoading` is `true` until an answer for this `id` arrives. On a page with no parent frame and no opener, nothing will ever answer, so it turns `false` as soon as the component mounts. The hook listens in any frame or opened window, since it can't tell the admin from anyone else who frames your page; messages still count only from `serverURL`'s origin and that window, so elsewhere it stays on `initialData` with `isLoading` `true`.

On such a page the hook doesn't listen and doesn't check its options, so a missing `serverURL` in a production build can't break your public pages. In a frame or an opened window, a bad `serverURL` or `apiRoute` goes to `onError`, or to `console.error` if you passed none, once for each mount and again whenever one of those options changes (twice in development under StrictMode, which mounts twice), and the page renders `initialData`.

Options: `serverURL` (an origin, no path), `initialData`, `depth?`, `apiRoute?` (default `/api`), `requestHandler?` (replaces `fetch`), `onError?` (each change that couldn't be merged, or a bad option; see the core package). Changing `serverURL`, `depth` or `apiRoute` subscribes again.

## `RefreshRouteOnSave`

If your server reads drafts itself, with a `read:drafts` key, render this and it calls `refresh` after each create, save, autosave, publish or delete in the admin. Events from any origin but `serverURL`'s are ignored. Like the hook, it does nothing on a page with no parent frame and no opener, and in a frame or an opened window a bad `serverURL` is logged with `console.error`, once for each mount and again whenever `serverURL` changes. React's StrictMode mounts twice in development, so there you'll see it twice.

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
