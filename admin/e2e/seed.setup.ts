import { readFileSync } from "node:fs";
import { ADMIN, PASSWORD, USERS, apiAs, expect, test } from "./fixtures.ts";

// After setup.spec.ts has made the Admin: the schema every spec names, and one account per role.
test("seed the schema and the role accounts", async () => {
  const api = await apiAs(ADMIN.email);
  const schemas = JSON.parse(readFileSync(new URL("schema.json", import.meta.url), "utf8")) as { slug: string }[];
  for (const schema of schemas) {
    const res = await api.post("/api/admin/collections", { data: schema });
    expect(res.status(), `${schema.slug}: ${await res.text()}`).toBe(201);
  }
  for (const role of ["editor", "author", "viewer"] as const) {
    const res = await api.post("/api/users", { data: { ...USERS[role], password: PASSWORD, role } });
    expect(res.status(), await res.text()).toBe(201);
  }
  await api.dispose();
});
