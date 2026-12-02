import { createApp, defineComponent, h, shallowRef } from "vue";
import { useLivePreview } from "@tachyoncms/live-preview-vue";
import { ADMIN, STORED } from "../origins.ts";
import { control, reported, view } from "./render.ts";
import type { UseLivePreviewOptions } from "@tachyoncms/live-preview-vue";
import type { Doc } from "@tachyoncms/live-preview";

// An object replaced on every change, as a parent re-rendering `:cms="{ url }"` would.
const cms = shallowRef({ url: ADMIN });
const depth = shallowRef(1);
const initialData = shallowRef(STORED);
const apiRoute = shallowRef<string | undefined>(undefined);
// The binding reads onError when it reports, so setting it here takes effect.
const options: UseLivePreviewOptions<Doc> = {
  serverURL: () => cms.value.url,
  depth,
  apiRoute,
  initialData: () => initialData.value,
};

const Page = defineComponent(() => {
  const { data, isLoading } = useLivePreview(options);
  return () => {
    const v = view(data.value);
    return h("div", [
      h("p", { id: "title" }, v.title),
      h("p", { id: "author" }, v.author),
      h("p", { id: "loading" }, String(isLoading.value)),
    ]);
  };
});

const app = createApp(Page);
app.mount("#app");
control({
  set: (patch) => {
    if (patch.serverURL !== undefined) cms.value = { url: patch.serverURL };
    if (patch.depth !== undefined) depth.value = patch.depth;
    if (patch.initialData !== undefined) initialData.value = patch.initialData;
    if (patch.report) options.onError = (e) => reported.push(String(e));
    if (patch.apiRoute !== undefined) apiRoute.value = patch.apiRoute;
  },
  unmount: () => app.unmount(),
});
