import { createApp, defineComponent, h } from "vue";
import { useLivePreview } from "@tachyoncms/live-preview-vue";
import { ADMIN, STORED } from "../origins.ts";
import { view } from "./render.ts";

const Page = defineComponent(() => {
  const { data, isLoading } = useLivePreview({ serverURL: ADMIN, initialData: STORED, depth: 1 });
  return () => {
    const v = view(data.value);
    return h("div", [
      h("p", { id: "title" }, v.title),
      h("p", { id: "author" }, v.author),
      h("p", { id: "loading" }, String(isLoading.value)),
    ]);
  };
});

createApp(Page).mount("#app");
