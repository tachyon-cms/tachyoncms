import { createElement as h, useState } from "react";
import { createRoot } from "react-dom/client";
import { RefreshRouteOnSave, useLivePreview } from "@tachyoncms/live-preview-react";
import { ADMIN, STORED } from "../origins.ts";
import { control, reported, view } from "./render.ts";
import type { Props } from "./render.ts";

function Page(props: Props) {
  // A new object every render, as an inline literal would be.
  const initialData = { ...props.initialData };
  const { data, isLoading } = useLivePreview({
    serverURL: props.serverURL,
    initialData,
    depth: props.depth,
    apiRoute: props.apiRoute,
    onError: props.report ? (e) => reported.push(String(e)) : undefined,
  });
  const [refreshes, setRefreshes] = useState(0);
  const v = view(data);
  return h(
    "div",
    null,
    h("p", { id: "title" }, v.title),
    h("p", { id: "author" }, v.author),
    h("p", { id: "loading" }, String(isLoading)),
    h("p", { id: "refreshes" }, String(refreshes)),
    h(RefreshRouteOnSave, { serverURL: props.serverURL, refresh: () => setRefreshes((n) => n + 1) }),
  );
}

let props: Props = { serverURL: ADMIN, depth: 1, initialData: STORED };
const root = createRoot(document.getElementById("app")!);
root.render(h(Page, props));
control({
  set: (patch) => root.render(h(Page, (props = { ...props, ...patch }))),
  unmount: () => root.unmount(),
});
