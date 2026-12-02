import { createElement as h, useState } from "react";
import { createRoot } from "react-dom/client";
import { RefreshRouteOnSave, useLivePreview } from "@tachyoncms/live-preview-react";
import { ADMIN, STORED } from "../origins.ts";
import { view } from "./render.ts";

function Page() {
  const { data, isLoading } = useLivePreview({ serverURL: ADMIN, initialData: STORED, depth: 1 });
  const [refreshes, setRefreshes] = useState(0);
  const v = view(data);
  return h(
    "div",
    null,
    h("p", { id: "title" }, v.title),
    h("p", { id: "author" }, v.author),
    h("p", { id: "loading" }, String(isLoading)),
    h("p", { id: "refreshes" }, String(refreshes)),
    h(RefreshRouteOnSave, { serverURL: ADMIN, refresh: () => setRefreshes((n) => n + 1) }),
  );
}

createRoot(document.getElementById("app")!).render(h(Page));
