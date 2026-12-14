import { startServer } from "./server.ts";
import { startProxy } from "./tls-proxy.ts";

/** The server every test shares, behind https on localhost:3443. Returns the teardown. */
export default async function globalSetup() {
  const server = await startServer({ port: 3100 });
  const proxy = await startProxy(server.url, 3443);
  // Workers inherit it: a test can check a file has left the default storage.
  process.env.TACHYON_E2E_UPLOADS = server.uploads;
  return async () => {
    await proxy.stop();
    await server.stop();
  };
}
