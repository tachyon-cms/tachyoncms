// A real server for the e2e suite: the debug binary, which embeds admin/build, on a database
// of its own, with its files in a temp folder.
import { execFileSync, spawn } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const ROOT = resolve(import.meta.dirname, "../..");
const BIN = join(ROOT, "target/debug/tachyon");
/** The Postgres server the databases are made on: CI's service, or `DATABASE_URL`. */
const POSTGRES = process.env.DATABASE_URL ?? "postgres://tachyon:tachyon@localhost:5432/tachyon";

/** The shared install's ports: the server, and the https proxy the browsers use. Set these to
 * run two copies of the suite at once. */
export const API_PORT = Number(process.env.TACHYON_E2E_API_PORT ?? 3100);
export const HTTPS_PORT = Number(process.env.TACHYON_E2E_HTTPS_PORT ?? 3443);
/** Where the shared install is opened, and the `public_url` it's told it has. */
export const BASE = `https://localhost:${HTTPS_PORT}`;

/** A port nothing listens on right now. */
export function freePort(): Promise<number> {
  return new Promise((done, fail) => {
    const s = createServer();
    s.on("error", fail);
    s.listen(0, "127.0.0.1", () => {
      const { port } = s.address() as { port: number };
      s.close(() => done(port));
    });
  });
}

const psql = (sql: string) => execFileSync("psql", [POSTGRES, "-q", "-v", "ON_ERROR_STOP=1", "-c", sql], { stdio: "pipe" });

/** `setupToken` is what `POST /api/setup` needs until the first Admin exists. */
export type Server = { url: string; db: string; uploads: string; setupToken: string; stop: () => Promise<void> };

/** A setup token for the install `env` names, from `tachyon setup-token`, as its owner would
 * get one: the link it prints ends in the token. */
function setupToken(cwd: string, env: NodeJS.ProcessEnv): string {
  const out = execFileSync(BIN, ["setup-token"], { cwd, env, stdio: ["ignore", "pipe", "pipe"] }).toString();
  const token = /\/admin\/setup#token=([A-Za-z0-9_-]{43})\s*$/.exec(out)?.[1];
  if (!token) throw new Error(`tachyon setup-token printed no setup link: ${out}`);
  return token;
}

/** Makes a fresh database, migrates it, and serves it on `port` (a free one by default).
 * Every request comes from 127.0.0.1, so the per-client lockout is 1000 wrong passwords
 * unless `lockoutAttempts` says otherwise; null leaves the server's default. `env` is set last,
 * so it can change any of the above. */
export async function startServer(
  opts: { lockoutAttempts?: number | null; port?: number; publicUrl?: string; env?: Record<string, string> } = {},
): Promise<Server> {
  const port = opts.port ?? (await freePort());
  const url = `http://127.0.0.1:${port}`;
  const name = `tachyon_e2e_${Date.now().toString(36)}_${crypto.randomUUID().slice(0, 6)}`;
  psql(`CREATE DATABASE ${name}`);
  const db = Object.assign(new URL(POSTGRES), { pathname: `/${name}` }).href;
  const dir = mkdtempSync(join(tmpdir(), "tachyon-e2e-"));
  const env = {
    ...process.env,
    TACHYON_DATABASE_URL: db,
    TACHYON_LISTEN: `127.0.0.1:${port}`,
    TACHYON_PUBLIC_URL: opts.publicUrl ?? BASE,
    ...(opts.lockoutAttempts !== null && { TACHYON_AUTH__LOCKOUT_ATTEMPTS: String(opts.lockoutAttempts ?? 1000) }),
    // No calls to the breach service from a test run, and fast hashing.
    TACHYON_AUTH__BREACH_CHECK: "false",
    TACHYON_AUTH__ARGON2_MEMORY_KIB: "8192",
    TACHYON_STORAGE__DEFAULT__ADAPTER: "local",
    TACHYON_STORAGE__DEFAULT__ROOT: join(dir, "uploads"),
    TACHYON_UPLOADS__TEMP_DIR: join(dir, "tmp"),
    // The media spec pastes from a fixture on 127.0.0.1 through skipSafeFetch.
    TACHYON_UPLOADS__ALLOW_SKIP_SAFE_FETCH: "true",
    ...opts.env,
  };
  let child: ReturnType<typeof spawn> | undefined;
  let token: string;
  let exited: Promise<void> = Promise.resolve();
  const stop = async () => {
    if (child && child.exitCode === null) {
      child.kill("SIGTERM");
      await exited;
    }
    psql(`DROP DATABASE IF EXISTS ${name} WITH (FORCE)`);
    rmSync(dir, { recursive: true, force: true });
  };
  try {
    // In the temp folder, so no tachyon.toml nearby is read.
    execFileSync(BIN, ["migrate"], { cwd: dir, env, stdio: "pipe" });
    // Before serve, so the server finds a token stored and logs none of its own.
    token = setupToken(dir, env);
    const server = spawn(BIN, ["serve"], { cwd: dir, env, stdio: ["ignore", "ignore", "inherit"] });
    child = server;
    exited = new Promise<void>((done) => server.once("exit", () => done()));
    for (let i = 0; ; i++) {
      if (server.exitCode !== null) throw new Error(`tachyon serve exited with ${server.exitCode}`);
      try {
        // A timeout, so something else holding the port can't hang the start.
        if ((await fetch(`${url}/api/setup`, { signal: AbortSignal.timeout(1000) })).ok) break;
      } catch {
        // not listening yet
      }
      if (i > 300) throw new Error(`tachyon serve didn't answer on ${url}`);
      await new Promise((r) => setTimeout(r, 100));
    }
  } catch (e) {
    // Nothing left behind: no server, database or temp folder.
    await stop();
    throw e;
  }
  return { url, db, uploads: join(dir, "uploads"), setupToken: token, stop };
}
