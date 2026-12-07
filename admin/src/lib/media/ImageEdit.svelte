<script lang="ts">
  import { tick, untrack } from "svelte";
  import { t } from "#lib/i18n/t.ts";
  import { FULL, arrow, cropPixels, imageEdits, moveFocal, moveHandle, type Handle, type Point, type Rect } from "./crop.ts";
  import { refusal, type UploadOptions } from "./upload.ts";

  type Edits = NonNullable<ReturnType<typeof imageEdits>>;

  // The image dialog (spec, focal point and crop): over the stored image, a focal point and a
  // crop, by pointer or keyboard. Nothing is sent until Save; Cancel or Escape changes nothing.
  let {
    doc,
    upload,
    onsave,
    onclose,
  }: {
    /** The document as last read or saved: its image, size and focal point. */
    doc: Record<string, unknown>;
    upload: UploadOptions;
    /** Sends the edit; the caller closes the dialog once it's taken. A throw is shown here. */
    onsave: (edits: Edits, opts: { onHold: () => void }) => Promise<unknown>;
    onclose: () => void;
  } = $props();

  const id = $props.id();
  const num = (v: unknown, or: number) => (typeof v === "number" && Number.isFinite(v) ? v : or);
  // Read once: the dialog edits from what it opened with. Unset options are the server's
  // default, on.
  const { width, height, from, cropOn, focalOn } = untrack(() => ({
    width: num(doc.width, 0),
    height: num(doc.height, 0),
    from: { x: num(doc.focalX, 50), y: num(doc.focalY, 50) } as Point,
    cropOn: upload.crop !== false,
    focalOn: upload.focalPoint !== false,
  }));

  let focal = $state<Point>({ ...from });
  let crop = $state<Rect>({ ...FULL });
  let phase = $state<"idle" | "saving" | "held">("idle");
  let problem = $state("");

  let el: HTMLDialogElement;
  let frame = $state<HTMLElement>();

  $effect(() => {
    el.showModal();
    // The first thing to set: the focal point, else the crop's X.
    el.querySelector<HTMLElement>(".focal, input")?.focus();
    return () => el.close();
  });

  const HANDLES: { h: Exclude<Handle, "move">; label: string }[] = [
    { h: "nw", label: t("media.handle.nw") },
    { h: "n", label: t("media.handle.n") },
    { h: "ne", label: t("media.handle.ne") },
    { h: "e", label: t("media.handle.e") },
    { h: "se", label: t("media.handle.se") },
    { h: "s", label: t("media.handle.s") },
    { h: "sw", label: t("media.handle.sw") },
    { h: "w", label: t("media.handle.w") },
  ];
  const tenth = (v: number) => Math.round(v * 10) / 10;
  const where = $derived(t("media.focalAt", { x: Math.round(focal.x), y: Math.round(focal.y) }));
  const size = $derived(cropPixels(crop, width, height));

  // A drag: the focal point, or a handle from where it started.
  let drag: { h: Handle | "focal"; start: Rect; x: number; y: number } | null = null;
  /** The pointer's place on the image, in percent. */
  function at(e: PointerEvent): Point {
    const r = frame!.getBoundingClientRect();
    return { x: ((e.clientX - r.left) / r.width) * 100, y: ((e.clientY - r.top) / r.height) * 100 };
  }
  function down(e: PointerEvent, h: Handle | "focal") {
    if (e.button !== 0 || phase !== "idle") return;
    e.preventDefault();
    e.stopPropagation();
    (e.currentTarget as HTMLElement).setPointerCapture?.(e.pointerId);
    const p = at(e);
    drag = { h, start: { ...crop }, ...p };
    if (h === "focal") {
      place(p);
      (e.currentTarget as HTMLElement).focus();
    }
  }
  function place(p: Point) {
    // Whole percents: finer than a pointer can aim, and what the keys step by.
    focal = { x: Math.round(Math.min(100, Math.max(0, p.x))), y: Math.round(Math.min(100, Math.max(0, p.y))) };
  }
  function move(e: PointerEvent) {
    if (!drag) return;
    const p = at(e);
    if (drag.h === "focal") place(p);
    else {
      crop = moveHandle(drag.start, drag.h, Math.round(p.x - drag.x), Math.round(p.y - drag.y));
    }
  }
  const up = () => (drag = null);

  function focalKey(e: KeyboardEvent) {
    if (!arrow(e.key, e.shiftKey)) return;
    e.preventDefault();
    focal = moveFocal(focal, e.key, e.shiftKey);
  }
  function handleKey(e: KeyboardEvent, h: Handle) {
    const d = arrow(e.key, e.shiftKey);
    if (!d) return;
    e.preventDefault();
    crop = moveHandle(crop, h, d.x, d.y);
  }

  // Each number moves one edge, or the whole crop for X and Y, as a handle would.
  const INPUTS = [
    { key: "x", label: t("media.cropX"), handle: "move", dx: 1, dy: 0 },
    { key: "y", label: t("media.cropY"), handle: "move", dx: 0, dy: 1 },
    { key: "width", label: t("media.cropWidth"), handle: "e", dx: 1, dy: 0 },
    { key: "height", label: t("media.cropHeight"), handle: "s", dx: 0, dy: 1 },
  ] as const;
  function typed(e: Event & { currentTarget: HTMLInputElement }, i: (typeof INPUTS)[number]) {
    const v = e.currentTarget.valueAsNumber;
    if (!Number.isFinite(v)) return;
    const by = v - crop[i.key];
    crop = moveHandle(crop, i.handle, by * i.dx, by * i.dy);
    // What the crop could take, when the number typed reached past the image.
    if (crop[i.key] !== v) e.currentTarget.value = String(tenth(crop[i.key]));
  }

  function reset() {
    focal = { ...from };
    crop = { ...FULL };
    problem = "";
  }

  async function save() {
    problem = "";
    const edits = imageEdits({ crop, focal }, { crop: cropOn, focal: focalOn, width, height, from });
    if (!edits) return onclose();
    phase = "saving";
    try {
      await onsave(edits, { onHold: () => (phase = "held") });
    } catch (e) {
      problem = t("media.editRefused", { reason: refusal(e) });
      await tick();
    } finally {
      phase = "idle";
    }
  }
</script>

<dialog
  bind:this={el}
  aria-labelledby="{id}-title"
  aria-describedby="{id}-intro"
  oncancel={(e) => {
    e.preventDefault();
    // A save under way finishes or fails here first.
    if (phase === "idle") onclose();
  }}
>
  <h2 id="{id}-title">{t("media.editImage")}</h2>
  <p id="{id}-intro" class="intro">{t("media.editIntro")}</p>
  <div class="body">
    <div class="stage">
      <!-- Pointer only: the focal point and each handle below take the keyboard. -->
      <!-- svelte-ignore a11y_no_static_element_interactions -->
      <div class="frame" bind:this={frame} onpointerdown={(e) => focalOn && down(e, "focal")} onpointermove={move} onpointerup={up} onpointercancel={up}>
        <img src={String(doc.url ?? "")} alt={String(doc.alt ?? "")} draggable="false" />
        {#if cropOn}
          <div class="shade" aria-hidden="true">
            <div class="window" style:left="{crop.x}%" style:top="{crop.y}%" style:width="{crop.width}%" style:height="{crop.height}%"></div>
          </div>
          <div class="crop" style:left="{crop.x}%" style:top="{crop.y}%" style:width="{crop.width}%" style:height="{crop.height}%">
            {#each HANDLES as { h, label } (h)}
              <button
                type="button"
                class="handle {h}"
                aria-label={label}
                aria-describedby="{id}-keys"
                disabled={phase !== "idle"}
                onkeydown={(e) => handleKey(e, h)}
                onpointerdown={(e) => down(e, h)}
              ></button>
            {/each}
          </div>
        {/if}
        {#if focalOn}
          <div
            class="focal"
            role="slider"
            tabindex="0"
            aria-label={t("media.focalPoint")}
            aria-roledescription={t("media.focalRole")}
            aria-valuemin="0"
            aria-valuemax="100"
            aria-valuenow={Math.round(focal.x)}
            aria-valuetext={where}
            aria-describedby="{id}-keys"
            style:left="{focal.x}%"
            style:top="{focal.y}%"
            onkeydown={focalKey}
            onpointerdown={(e) => down(e, "focal")}
          ></div>
        {/if}
      </div>
    </div>
    <div class="controls">
      {#if focalOn}
        <section>
          <h3>{t("media.focalPoint")}</h3>
          <p class="where">{where}</p>
        </section>
      {/if}
      {#if cropOn}
        <fieldset>
          <legend>{t("media.crop")}</legend>
          <div class="numbers">
            {#each INPUTS as i (i.key)}
              <div>
                <label for="{id}-{i.key}">{i.label}</label>
                <span class="unit">
                  <input id="{id}-{i.key}" type="number" min="0" max="100" step="any" value={tenth(crop[i.key])} oninput={(e) => typed(e, i)} />
                  <span aria-hidden="true">%</span>
                </span>
              </div>
            {/each}
          </div>
          <p class="size">{t("media.cropsTo", { width: size.width, height: size.height })}</p>
        </fieldset>
      {/if}
      <p id="{id}-keys" class="hint">{t("media.editKeys")}</p>
    </div>
  </div>
  {#if problem}<p class="field-error" role="alert">{problem}</p>{/if}
  <p class="said" role="status">{phase === "held" ? t("media.held") : phase === "saving" ? t("media.sizing") : ""}</p>
  <div class="actions">
    <button type="button" class="reset" onclick={reset} disabled={phase !== "idle"}>{t("media.reset")}</button>
    <button type="button" onclick={onclose} disabled={phase !== "idle"}>{t("media.cancel")}</button>
    <button type="button" class="primary" onclick={save} disabled={phase !== "idle"}>{phase === "idle" ? t("edit.save") : t("edit.saving")}</button>
  </div>
</dialog>

<style>
  dialog {
    width: min(60rem, calc(100vw - 2rem));
    max-height: calc(100dvh - 2rem);
    box-sizing: border-box;
    border: 1px solid var(--c-border);
    border-radius: 8px;
    padding: 1.5rem;
    background: var(--c-surface);
    color: var(--c-text);
  }
  dialog::backdrop {
    background: rgb(17 19 21 / 0.6);
  }
  h2 {
    margin: 0 0 0.25rem;
    font-size: 1.25rem;
  }
  .intro {
    margin: 0 0 1rem;
    max-width: 60ch;
    color: var(--c-muted);
  }
  .body {
    display: grid;
    grid-template-columns: minmax(0, 1fr) 15rem;
    gap: 1.5rem;
    align-items: start;
  }
  .stage {
    display: grid;
    place-items: center;
    /* Room around the image for the handles on its edges. */
    padding: 1rem;
    border-radius: 4px;
    /* A checkerboard, as in the file panel, so a transparent image's edges show. */
    background: repeating-conic-gradient(#eceef0 0 25%, #fff 0 50%) 0 0 / 16px 16px;
  }
  .frame {
    position: relative;
    line-height: 0;
    touch-action: none;
    user-select: none;
    cursor: crosshair;
  }
  img {
    display: block;
    max-width: 100%;
    max-height: min(60dvh, 32rem);
  }
  .shade {
    position: absolute;
    inset: 0;
    overflow: hidden;
    pointer-events: none;
  }
  /* What's cut away is dimmed; the part kept shows as it is. */
  .window {
    position: absolute;
    box-shadow: 0 0 0 100vmax rgb(17 19 21 / 0.55);
  }
  .crop {
    position: absolute;
    box-sizing: border-box;
    border: 1px solid #fff;
    outline: 1px solid rgb(17 19 21 / 0.6);
    pointer-events: none;
    /* Thirds, the lines a photographer crops by. */
    background:
      linear-gradient(to right, transparent calc(33.33% - 0.5px), rgb(255 255 255 / 0.45) 0 calc(33.33% + 0.5px), transparent 0 calc(66.67% - 0.5px), rgb(255 255 255 / 0.45) 0 calc(66.67% + 0.5px), transparent 0),
      linear-gradient(to bottom, transparent calc(33.33% - 0.5px), rgb(255 255 255 / 0.45) 0 calc(33.33% + 0.5px), transparent 0 calc(66.67% - 0.5px), rgb(255 255 255 / 0.45) 0 calc(66.67% + 0.5px), transparent 0);
  }
  .handle {
    position: absolute;
    width: 1.5rem;
    height: 1.5rem;
    min-height: 0;
    margin: -0.75rem 0 0 -0.75rem;
    padding: 0;
    border: 0;
    background: none;
    pointer-events: auto;
    touch-action: none;
  }
  /* The square drawn is smaller than the 24 px target around it. */
  .handle::before {
    content: "";
    position: absolute;
    inset: 0.375rem;
    border: 1px solid var(--c-text);
    background: #fff;
  }
  .handle:focus-visible {
    outline: 2px solid var(--c-focus);
    outline-offset: 0;
  }
  .handle:focus-visible::before {
    background: var(--c-accent);
    border-color: #fff;
  }
  .n,
  .s {
    left: 50%;
    cursor: ns-resize;
  }
  .e,
  .w {
    top: 50%;
    cursor: ew-resize;
  }
  .nw,
  .n,
  .ne {
    top: 0;
  }
  .sw,
  .s,
  .se {
    top: 100%;
  }
  .nw,
  .w,
  .sw {
    left: 0;
  }
  .ne,
  .e,
  .se {
    left: 100%;
  }
  .nw,
  .se {
    cursor: nwse-resize;
  }
  .ne,
  .sw {
    cursor: nesw-resize;
  }
  .focal {
    position: absolute;
    width: 1.75rem;
    height: 1.75rem;
    margin: -0.875rem 0 0 -0.875rem;
    box-sizing: border-box;
    border: 2px solid #fff;
    border-radius: 50%;
    /* A dark ring outside the white one, so it shows on a light image and a dark one. */
    box-shadow:
      0 0 0 2px var(--c-text),
      inset 0 0 0 2px var(--c-text);
    background: radial-gradient(circle, var(--c-accent) 0 3px, transparent 3.5px);
    cursor: grab;
    touch-action: none;
  }
  .focal:focus-visible {
    outline: 2px solid var(--c-focus);
    outline-offset: 3px;
  }
  .controls {
    display: grid;
    gap: 1.25rem;
  }
  h3 {
    margin: 0 0 0.25rem;
    font-size: 0.9375rem;
  }
  section,
  fieldset {
    margin: 0;
  }
  fieldset {
    padding: 0;
    border: 0;
  }
  legend {
    padding: 0;
    font-size: 0.9375rem;
    font-weight: 600;
  }
  .where,
  .size {
    margin: 0;
    font-variant-numeric: tabular-nums;
  }
  .size {
    margin-top: 0.5rem;
    color: var(--c-muted);
  }
  .numbers {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 0 0.75rem;
  }
  .numbers label {
    margin: 0.5rem 0 0.25rem;
    font-size: 0.875rem;
  }
  .unit {
    display: flex;
    align-items: center;
    gap: 0.25rem;
  }
  .unit input {
    min-width: 0;
    font-variant-numeric: tabular-nums;
  }
  .hint {
    margin: 0;
  }
  .field-error {
    margin-top: 1rem;
  }
  .said {
    margin: 1rem 0 0;
    color: var(--c-muted);
  }
  .said:empty {
    margin: 0;
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem;
    justify-content: flex-end;
    margin-top: 1.25rem;
  }
  /* Reset sits apart: it undoes, the other two end the dialog. */
  .reset {
    margin-right: auto;
  }
  @media (max-width: 40rem) {
    dialog {
      padding: 1rem;
    }
    .body {
      grid-template-columns: minmax(0, 1fr);
      gap: 1rem;
    }
    img {
      max-height: 40dvh;
    }
  }
</style>
