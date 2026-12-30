import { API_PORT, HTTPS_PORT, startServer } from "./server.ts";
import { startProxy } from "./tls-proxy.ts";

/** The server every test shares, behind https on localhost:HTTPS_PORT. Returns the teardown. */
export default async function globalSetup() {
  const server = await startServer({ port: API_PORT });
  const proxy = await startProxy(server.url, HTTPS_PORT);
  // Workers inherit it: a test can check a file has left the default storage.
  process.env.TACHYON_E2E_UPLOADS = server.uploads;
  // setup.spec.ts makes the shared install's Admin with it.
  process.env.TACHYON_E2E_SETUP_TOKEN = server.setupToken;
  return async () => {
    await proxy.stop();
    await server.stop();
  };
}
