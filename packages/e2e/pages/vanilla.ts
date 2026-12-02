import { subscribe } from "@tachyoncms/live-preview";
import { ADMIN, STORED } from "../origins.ts";
import { view } from "./render.ts";

const app = document.getElementById("app")!;
const render = (data: Record<string, unknown>, loading: boolean) => {
  const v = view(data);
  app.innerHTML = "";
  for (const [id, text] of [["title", v.title], ["author", v.author], ["loading", String(loading)]]) {
    const p = document.createElement("p");
    p.id = id!;
    p.textContent = text!;
    app.append(p);
  }
};
render(STORED, true);
subscribe({ serverURL: `${ADMIN}/`, depth: 1, callback: (data) => render(data, false) });
