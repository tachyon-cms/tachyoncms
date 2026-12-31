// https in front of the server, as production has it: the `__Host-` cookie is `Secure`, and
// WebKit on Linux drops a `Secure` cookie on plain http, even on localhost.
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { request } from "node:http";
import { createServer } from "node:https";
import { tmpdir } from "node:os";
import { join } from "node:path";

/** A self-signed certificate for localhost, good for a day. */
function certificate() {
  const dir = mkdtempSync(join(tmpdir(), "tachyon-tls-"));
  try {
    const key = join(dir, "key.pem");
    const cert = join(dir, "cert.pem");
    execFileSync(
      "openssl",
      ["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-subj", "/CN=localhost", "-days", "1", "-keyout", key, "-out", cert],
      { stdio: "pipe" },
    );
    return { key: readFileSync(key), cert: readFileSync(cert) };
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

const STUCK_MS = 10_000;

/** Serves https on `port` and passes each request to `target` as it came, `Host` included,
 * adding nothing. */
export async function startProxy(target: string, port: number): Promise<{ stop: () => Promise<void> }> {
  const to = new URL(target);
  const server = createServer(certificate(), (req, res) => {
    // How far a request got, logged if it hasn't finished in STUCK_MS: a CI run once saw a
    // page hang with the server's 200 logged and no headers in the browser.
    const began = Date.now();
    const steps: string[] = [];
    const step = (name: string) => steps.push(`${name}+${Date.now() - began}ms`);
    const stuck = setTimeout(
      () => console.error(`tls-proxy: ${req.method} ${req.url} unfinished after ${STUCK_MS}ms: ${steps.join(" ") || "no step"}`),
      STUCK_MS,
    );
    stuck.unref();
    const upstream = request(
      { host: to.hostname, port: to.port, method: req.method, path: req.url, headers: req.headers },
      (answer) => {
        step(`answer ${answer.statusCode}`);
        res.writeHead(answer.statusCode ?? 502, answer.rawHeaders);
        step("head");
        answer.on("end", () => step("answer-end"));
        // A reply cut off mid-body: end the browser's response too, not leave it waiting.
        answer.on("error", (e) => {
          step(`answer-error ${e.message}`);
          res.destroy(e);
        });
        answer.on("aborted", () => step("answer-aborted"));
        answer.pipe(res);
      },
    );
    upstream.on("socket", (socket) => step(socket.connecting ? "socket new" : "socket reused"));
    upstream.on("error", (e) => {
      step(`upstream-error ${e.message}`);
      if (!res.headersSent) res.writeHead(502);
      res.end();
    });
    res.on("finish", () => clearTimeout(stuck));
    // The browser gave up: drop the request to the server with it.
    res.on("close", () => {
      clearTimeout(stuck);
      if (!res.writableFinished) upstream.destroy();
    });
    req.pipe(upstream);
  });
  // Node closes an idle connection after 5s, which can land just as a client reuses it: the
  // request then dies with ECONNRESET. Outlast any idle gap a test leaves instead.
  server.keepAliveTimeout = 120_000;
  server.headersTimeout = 125_000;
  await new Promise<void>((done) => server.listen(port, "127.0.0.1", done));
  return {
    stop: () =>
      new Promise<void>((done) => {
        server.closeAllConnections();
        server.close(() => done());
      }),
  };
}
