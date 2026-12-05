// Precompress build/ for the binary, which serves the .br and .gz siblings as they are.
import { readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { extname, join } from "node:path";
import { pathToFileURL } from "node:url";
import { brotliCompressSync, constants, gzipSync } from "node:zlib";

const TEXT = new Set([".html", ".js", ".css", ".json", ".svg", ".txt", ".webmanifest"]);

function* walk(dir) {
  for (const name of readdirSync(dir)) {
    const p = join(dir, name);
    if (statSync(p).isDirectory()) yield* walk(p);
    else yield p;
  }
}

export function compress(buildDir) {
  for (const p of walk(buildDir)) {
    // index.html gets a fresh nonce on every response, so it is never precompressed.
    if (p === join(buildDir, "index.html") || !TEXT.has(extname(p))) continue;
    const bytes = readFileSync(p);
    if (bytes.length <= 1024) continue;
    writeFileSync(`${p}.br`, brotliCompressSync(bytes, { params: { [constants.BROTLI_PARAM_QUALITY]: 11 } }));
    writeFileSync(`${p}.gz`, gzipSync(bytes, { level: 9 }));
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) compress(process.argv[2] ?? "build");
