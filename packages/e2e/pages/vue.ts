import { createApp, defineComponent, h, shallowRef } from "vue";
import { useLivePreview } from "@tachyoncms/live-preview-vue";
import { ADMIN, STORED } from "../origins.ts";
import { control, view } from "./render.ts";

const serverURL = shallowRef(ADMIN);
const depth = shallowRef(1);
const initialData = shallowRef(STORED);

const Page = defineComponent(() => {
  const { data, isLoading } = useLivePreview({ serverURL, depth, initialData: () => initialData.value });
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
    if (patch.serverURL !== undefined) serverURL.value = patch.serverURL;
    if (patch.depth !== undefined) depth.value = patch.depth;
    if (patch.initialData !== undefined) initialData.value = patch.initialData;
  },
  unmount: () => app.unmount(),
});
