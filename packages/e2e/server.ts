// The harness: an admin origin that also serves a stub of the live preview route, a site
// origin that serves the test front-ends, and a foreign origin that plays an attacker.
// The site pages are bundled from the built packages, so the build runs first.
import { createServer } from "node:http";
import type { IncomingMessage, ServerResponse } from "node:http";
import { build } from "esbuild";
import { ADMIN, EVIL, SITE, STORED } from "./origins.ts";

const bundle = await build({
  entryPoints: ["e2e/pages/vanilla.ts", "e2e/pages/react.ts", "e2e/pages/vue.ts"],
  bundle: true,
  format: "esm",
  write: false,
  outdir: "/",
  // Not tsconfig.json, whose `paths` point at the sources: the pages run what's published.
  tsconfigRaw: "{}",
  define: {
    "process.env.NODE_ENV": '"production"',
    __VUE_OPTIONS_API__: "false",
    __VUE_PROD_DEVTOOLS__: "false",
    __VUE_PROD_HYDRATION_MISMATCH_DETAILS__: "false",
  },
});
const scripts = new Map(bundle.outputFiles.map((f) => [f.path, f.text]));

/** Every live preview request, for the tests to read through `GET /requests`. */
let requests: { authorization: string | undefined; body: unknown; status: number }[] = [];

const send = (res: ServerResponse, status: number, type: string, body: string, headers = {}) => {
  res.writeHead(status, { "content-type": type, ...headers });
  res.end(body);
};

const read = async (req: IncomingMessage) => {
  let body = "";
  for await (const chunk of req) body += chunk;
  return body;
};

// The page that plays the admin: it frames a site page and posts to it as the admin would.
const admin = `<!doctype html><meta charset="utf-8"><title>admin</title>
<iframe id="site" width="800" height="400"></iframe>
<script>
  const frame = document.getElementById("site");
  frame.src = ${JSON.stringify(SITE)} + "/" + new URLSearchParams(location.search).get("page") + ".html";
  window.readies = 0;
  addEventListener("message", (e) => {
    if (e.origin === ${JSON.stringify(SITE)} && e.source === frame.contentWindow && e.data?.ready) window.readies++;
  });
  window.post = (msg) => frame.contentWindow.postMessage(msg, ${JSON.stringify(SITE)});
</script>`;

// Each site page keeps the message listeners it has, for the tests to count.
const site = (name: string) => `<!doctype html><meta charset="utf-8"><title>${name}</title>
<script>
  window.listeners = new Set();
  const add = window.addEventListener, remove = window.removeEventListener;
  window.addEventListener = function (type, fn, o) {
    if (type === "message") listeners.add(fn);
    return add.call(this, type, fn, o);
  };
  window.removeEventListener = function (type, fn, o) {
    if (type === "message") listeners.delete(fn);
    return remove.call(this, type, fn, o);
  };
</script>
<div id="app"></div><script type="module" src="/${name}.js"></script>`;

const cors = { "access-control-allow-origin": SITE, vary: "origin" };

/** The live preview route, as the server answers it: the stored draft with `data` over it. */
async function livePreview(req: IncomingMessage, res: ServerResponse) {
  if (req.headers.origin !== SITE) return send(res, 403, "text/plain", "wrong origin");
  if (req.method === "OPTIONS") {
    return send(res, 204, "text/plain", "", {
      ...cors,
      "access-control-allow-methods": "POST",
      "access-control-allow-headers": "authorization, content-type",
      "access-control-max-age": "600",
    });
  }
  const { data, depth = 1 } = JSON.parse(await read(req));
  const authorization = req.headers.authorization;
  const ok = authorization?.startsWith("Bearer tcp_good_");
  requests.push({ authorization, body: { data, depth }, status: ok ? 200 : 401 });
  if (!ok) {
    const problem = JSON.stringify({ type: "about:blank", title: "Unauthorized", status: 401 });
    return send(res, 401, "application/problem+json", problem, cors);
  }
  const merged = { ...STORED, ...data };
  if (depth > 0 && merged.author === "a1") merged.author = { id: "a1", name: "Ada" };
  send(res, 200, "application/json", JSON.stringify(merged), cors);
}

function serve(origin: string, handle: (req: IncomingMessage, res: ServerResponse, path: string) => unknown) {
  const server = createServer((req, res) => {
    const path = new URL(req.url ?? "/", origin).pathname;
    Promise.resolve(handle(req, res, path)).catch((e) => send(res, 500, "text/plain", String(e)));
  });
  server.listen(Number(new URL(origin).port), "127.0.0.1");
}

const asAdmin = (_req: IncomingMessage, res: ServerResponse, path: string) =>
  path === "/admin.html" ? send(res, 200, "text/html", admin) : send(res, 404, "text/plain", "");

serve(ADMIN, (req, res, path) => {
  if (path === "/api/pages/p1/live-preview") return livePreview(req, res);
  if (path === "/requests") return send(res, 200, "application/json", JSON.stringify(requests));
  if (path === "/reset") return (requests = []), send(res, 204, "text/plain", "");
  return asAdmin(req, res, path);
});
serve(EVIL, asAdmin);
serve(SITE, (_req, res, path) => {
  const name = path.match(/^\/(vanilla|react|vue)\.(html|js)$/);
  if (!name) return send(res, 404, "text/plain", "");
  if (name[2] === "html") return send(res, 200, "text/html", site(name[1]!));
  send(res, 200, "text/javascript", scripts.get(`/${name[1]}.js`)!);
});
