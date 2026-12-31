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

`serverURL` is an origin: `http:` or `https:`, a host and maybe a port, nothing after it. `subscribe` throws on anything else, including a path such as `https://cms.example.com/admin`, because a path would match messages but send every request to the wrong place. If your API sits under a prefix, put the whole of it in `apiRoute`: `apiRoute: "/cms/api"`.

## What it does for you

- **Checks who's talking.** A message counts only when its origin is `serverURL`'s and it comes from the window that embeds or opened your page (`window.opener || window.parent`). Another tab on the same origin doesn't count. `ready` goes to that window addressed to that origin, never `*`.
- **Merges on the server.** Each change is sent to `POST {apiRoute}/{collection}/{id}/live-preview` (or `/globals/{slug}/live-preview`) as `{"data", "depth"}`, so links are populated and the read rules applied as a read of the draft would. Each slug and id is encoded as one path segment, and a request that would land anywhere but `serverURL`'s origin isn't sent.
- **Keeps the token in memory.** It's sent as `Authorization: Bearer`, never in a URL, storage or a log, and without cookies. Redirects aren't followed, so the token and the draft go nowhere else.
- **Waits when it must.** A change that arrives before a token is held until one lands, then goes out at once. A 401 means the token has ended, so it waits for the next one and sends the latest change. A 429 or 503 means the server wants you to slow down: it waits as long as `Retry-After` says (a minute at most, five seconds if the header is missing), plus up to half a second so pages refused together don't come back together, then sends the latest change. Any other failure leaves the last answer on the page until the next change, and goes to `onError` if you passed one.
- **Doesn't flood the server.** Once there's a token, changes are debounced by 100 ms, and a newer change aborts the request still in flight.

## API

- `subscribe({ callback, serverURL, depth?, apiRoute?, requestHandler?, onError? })` starts listening and sends `ready`. Returns a subscription for `unsubscribe`. `apiRoute` defaults to `/api` and must start with one `/`, with no backslash or control character. `requestHandler(url, init)` replaces `fetch`. `onError(error)` hears about each change that couldn't be merged: a `LivePreviewError` for a refused request (its `status` tells you which; 401, 429 and 503 never reach it), the `fetch` error when the request never got an answer or was redirected (a CORS block from an unset `site_url` looks like this), an `Error` for a message that can't be routed (it names no document, or a slug or id of `.` or `..`), or a `SyntaxError` when the answer isn't JSON. Nothing is logged unless you log it.
- `unsubscribe(subscription)` stops listening and aborts any request in flight.
- `ready(serverURL)` tells the admin you're listening. `subscribe` already does.
- `originOf(serverURL)` returns the origin, or throws the `TypeError` that `subscribe` would. Use it to check a `serverURL` up front.
- `isLivePreviewEvent(event, serverURL)` and `isDocumentEvent(event, serverURL)` tell you whether a `MessageEvent` is a form change, or a create, save, autosave, publish or delete, from the admin.
- `mergeData({ serverURL, token, collection?, global?, id?, data, depth?, apiRoute?, signal?, requestHandler? })` makes one live preview request. It throws a `LivePreviewError` with the `status` of an error answer.

## License

MIT
