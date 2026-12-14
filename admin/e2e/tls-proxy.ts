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

/** Serves https on `port` and passes each request to `target` as it came, `Host` included,
 * adding nothing. */
export async function startProxy(target: string, port: number): Promise<{ stop: () => Promise<void> }> {
  const to = new URL(target);
  const server = createServer(certificate(), (req, res) => {
    const upstream = request(
      { host: to.hostname, port: to.port, method: req.method, path: req.url, headers: req.headers },
      (answer) => {
        res.writeHead(answer.statusCode ?? 502, answer.rawHeaders);
        answer.pipe(res);
      },
    );
    upstream.on("error", () => {
      if (!res.headersSent) res.writeHead(502);
      res.end();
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
