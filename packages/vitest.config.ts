import { fileURLToPath } from "node:url";
import { defineConfig } from "vitest/config";

// The source, so the unit tests need no build first.
const core = fileURLToPath(new URL("./live-preview/src/index.ts", import.meta.url));

export default defineConfig({
  resolve: { alias: { "@tachyoncms/live-preview": core } },
  test: { include: ["*/test/**/*.test.ts"] },
});
