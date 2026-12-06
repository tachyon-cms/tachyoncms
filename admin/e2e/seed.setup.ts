import { readFileSync } from "node:fs";
import { ADMIN, PASSWORD, USERS, apiAs, expect, test } from "./fixtures.ts";

// After setup.spec.ts has made the Admin: the schema every spec names, and one account per role.
// A slug listed a second time is changed to that schema, for a join on a collection made later.
test("seed the schema and the role accounts", async () => {
  const api = await apiAs(ADMIN.email);
  const schemas = JSON.parse(readFileSync(new URL("schema.json", import.meta.url), "utf8")) as { slug: string }[];
  const made = new Set<string>();
  for (const schema of schemas) {
    const again = made.has(schema.slug);
    made.add(schema.slug);
    const res = again
      ? await api.put(`/api/admin/collections/${schema.slug}`, { data: { schema } })
      : await api.post("/api/admin/collections", { data: schema });
    expect(res.status(), `${schema.slug}: ${await res.text()}`).toBe(again ? 200 : 201);
  }
  for (const role of ["editor", "author", "viewer"] as const) {
    const res = await api.post("/api/users", { data: { ...USERS[role], password: PASSWORD, role } });
    expect(res.status(), await res.text()).toBe(201);
  }
  await api.dispose();
});
