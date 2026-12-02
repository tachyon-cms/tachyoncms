# @tachyoncms/live-preview

Show a TachyonCMS document's unsaved changes on your site while someone types them in the admin. No framework needed, and no dependencies. For React or Vue, use [`@tachyoncms/live-preview-react`](https://www.npmjs.com/package/@tachyoncms/live-preview-react) or [`@tachyoncms/live-preview-vue`](https://www.npmjs.com/package/@tachyoncms/live-preview-vue).

```bash
npm install @tachyoncms/live-preview
```

Your page runs inside the admin's preview frame (or a window it opened). Subscribe, and you're called back with the document as it would read after a save:

```js
import { subscribe, unsubscribe } from "@tachyoncms/live-preview";

const sub = subscribe({
  serverURL: "https://cms.example.com",
  depth: 1,
  callback: (post) => { document.querySelector("h1").textContent = post.title; },
});
// later: unsubscribe(sub);
```

Your server needs `[live_preview] site_url` set to your site, so it answers your page's requests across origins.

## What it does for you

- **Checks who's talking.** A message counts only when its origin is `serverURL`'s (scheme, host and port; a path or trailing slash is fine). `ready` goes to `window.opener || window.parent` addressed to that origin, never `*`.
- **Merges on the server.** Each change is sent to `POST {apiRoute}/{collection}/{id}/live-preview` (or `/globals/{slug}/live-preview`) as `{"data", "depth"}`, so links are populated and field rules applied exactly as a read would.
- **Keeps the token in memory.** It's sent as `Authorization: Bearer`, never in a URL, storage or a log, and without cookies.
- **Waits when it must.** A change that arrives before a token is held until one lands. A 401 means the token has ended, so it waits for the next one and sends the latest change. Any other error leaves the last answer on the page until the next change.
- **Doesn't flood the server.** Changes are debounced by 100 ms, and a newer change aborts the request still in flight.

## API

- `subscribe({ callback, serverURL, depth?, apiRoute?, requestHandler? })` starts listening and sends `ready`. Returns a subscription for `unsubscribe`. `apiRoute` defaults to `/api`. `requestHandler(url, init)` replaces `fetch`.
- `unsubscribe(subscription)` stops listening and aborts any request in flight.
- `ready(serverURL)` tells the admin you're listening. `subscribe` already does.
- `isLivePreviewEvent(event, serverURL)` and `isDocumentEvent(event, serverURL)` tell you whether a `MessageEvent` is a form change or a save, autosave or publish, from the admin.
- `mergeData({ serverURL, token, collection?, global?, id?, data, depth?, apiRoute?, signal?, requestHandler? })` makes one live preview request. It throws a `LivePreviewError` with the `status` of an error answer.

## License

MIT
