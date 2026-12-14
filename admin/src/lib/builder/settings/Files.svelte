<script lang="ts" module>
  // Each draft size paired with its stored form when a baseline is first seen, by object: so
  // it holds through a rename and a removal, and across the tab being drawn again.
  const PAIRS = new WeakMap<object, WeakMap<object, Record<string, unknown>>>();
</script>

<script lang="ts">
  import "#lib/builder/text.ts";
  import { tick, untrack } from "svelte";
  import { canonicalJson } from "#lib/form/canonical.ts";
  import { t } from "#lib/i18n/t.ts";
  import { builderHref } from "#lib/nav.ts";
  import { fieldLabel, labelOf } from "#lib/schema/labels.ts";
  import type { Field, SchemaEntry } from "#lib/session.svelte.ts";
  import Dialog from "#lib/ui/Dialog.svelte";
  import { uploadLimits, type UploadLimits } from "../changes.ts";
  import { storedNames, uploadReferrers } from "../checks.ts";
  import { builder } from "../context.ts";
  import type { Draft } from "../draft.svelte.ts";
  import Check from "../options/Check.svelte";
  import Num from "../options/Num.svelte";
  import { inSentence } from "../types.ts";
  import ListInput from "./ListInput.svelte";

  type Obj = Record<string, unknown>;
  const isObj = (v: unknown): v is Obj => typeof v === "object" && v !== null && !Array.isArray(v);

  // Files (D9): whether the collection holds files, and each `upload` option the browser may
  // set. The three that switch off a server guard are shown, never edited (R6). An option put
  // back to its default goes, or takes the stored form back where the baseline had one, so an
  // undone edit reads clean; an `upload` left with no options is `true` again.
  let { draft, world, errorsAt }: { draft: Draft; world: SchemaEntry[]; errorsAt: (path: string | null, rule?: string) => string[] } = $props();
  const uid = $props.id();
  const s = $derived(draft.schema);
  const u = $derived((isObj(s.upload) ? s.upload : {}) as Obj);
  const base = $derived(isObj(draft.baseline?.upload) ? (draft.baseline.upload as Obj) : undefined);

  let limits = $state<UploadLimits | null>(null);
  $effect(() => {
    // Without them the storage is offered as stored, and sizes go unchecked till the preview.
    uploadLimits().then(
      (l) => (limits = l),
      () => {},
    );
  });

  // The server's defaults (uploads.rs), where they aren't `null` or `false`.
  const DEFAULTS: Obj = { storage: "default", crop: true, focalPoint: true, filesRequiredOnCreate: true, pasteURL: true, mimeTypes: [], imageSizes: [], fit: "cover" };
  const same = (a: unknown, b: unknown) => canonicalJson(a) === canonicalJson(b);
  const isDefault = (v: unknown, d: unknown) => v === undefined || v === null || same(v, d) || (d === null && v === false);
  function writeIn(target: Obj, was: Obj | undefined, key: string, value: unknown) {
    const d = key in DEFAULTS ? DEFAULTS[key] : null;
    const old = was?.[key];
    const next = isDefault(value, d) ? (old !== undefined && isDefault(old, d) ? old : undefined) : value;
    // `draft.set` removes a value equal to its fallback, and `null` equals none: a stored `null`
    // is written back, so it gets a fallback it can't equal.
    draft.set(target, key, next, next === null ? 0 : undefined);
  }
  function put(key: string, value: unknown) {
    const up = s.upload;
    if (!isObj(up)) {
      if (!isDefault(value, key in DEFAULTS ? DEFAULTS[key] : null)) draft.set(s, "upload", { [key]: value });
      return;
    }
    writeIn(up, base, key, value);
    if (!Object.keys(up).length) draft.set(s, "upload", base ? {} : true);
  }
  /** A copy of `o` with `key` set, or left out when `v` is undefined. */
  const withKey = (o: unknown, key: string, v: unknown): Obj => {
    const out = { ...(isObj(o) ? o : {}) };
    if (v === undefined) delete out[key];
    else out[key] = v;
    return out;
  };
  const nonEmpty = (o: Obj) => (Object.values(o).some((v) => v !== undefined && v !== null) ? o : undefined);

  // Holding files: on asks first; off is refused while upload fields elsewhere take files from here.
  const on = $derived(s.upload !== undefined && s.upload !== null && s.upload !== false);
  const refs = $derived(uploadReferrers(s.slug, world.map((e) => e.schema)));
  let asking = $state(false);
  let refused = $state(false);
  // What `upload` was when turned off, brought back when it's turned on again.
  let lastOn: unknown;
  const refusing = $derived(refused && refs.length > 0);
  const holdShown = $derived(refusing || errorsAt(null, "uploadReferrers").length > 0 || errorsAt(null, "uploadKind").length > 0);
  let hold = $state<HTMLInputElement>();
  const holdErrors = $derived(errorsAt(null, "uploadKind"));
  const referrersLine = $derived(t("builder.files.referrers", { fields: "\u0000" }).split("\u0000"));
  const b = builder();
  const usedAt = (r: (typeof refs)[number]) => t("builder.settings.usedAt", { type: nameOf(r), field: fieldLabel(r.f) });
  const nameOf = (e: { schema: { kind?: string } & Parameters<typeof labelOf>[0] }) => (e.schema.kind === "global" ? labelOf(e.schema).singular : labelOf(e.schema).plural);
  async function answer(yes: boolean) {
    asking = false;
    if (yes) draft.set(s, "upload", structuredClone(lastOn ?? $state.snapshot(draft.baseline?.upload) ?? true));
    await tick();
    hold?.focus();
  }

  const MB = 1024 * 1024;
  // A number the server would refuse, by its control's id: marked with why, and not written.
  let refusedAt = $state<Record<string, string>>({});
  const take = (id: string, why: string, write: () => void) => {
    refusedAt[id] = why;
    if (!why) write();
  };
  const quality = (n: number | undefined) => (n !== undefined && (n < 1 || n > 100) ? t("builder.files.qualityRange") : "");
  const atLeastOne = (n: number | undefined) => (n !== undefined && n < 1 ? t("builder.files.atLeastOne") : "");
  // Six figures: what's typed reads back as typed, and a small limit isn't shown as 0.
  const mb = (n: number) => Number((n / MB).toPrecision(6));

  const PRESETS: [string, () => string][] = [
    ["image/*", () => t("builder.files.images")],
    ["video/*", () => t("builder.files.video")],
    ["audio/*", () => t("builder.files.audio")],
    ["application/pdf", () => t("builder.files.pdf")],
  ];
  const mimes = $derived((Array.isArray(u.mimeTypes) ? u.mimeTypes : []) as string[]);
  const isPreset = (m: string) => PRESETS.some(([p]) => p === m);

  const sizes = $derived((Array.isArray(u.imageSizes) ? u.imageSizes : []) as Obj[]);
  // A size's stored form, by name: a removal moves the ones after it up.
  $effect.pre(() => {
    const b = draft.baseline;
    if (!b || PAIRS.has(b)) return;
    const stored = isObj(b.upload) && Array.isArray(b.upload.imageSizes) ? (b.upload.imageSizes as Obj[]) : [];
    // Sizes are edited only here, so when a baseline is first seen they're still as loaded.
    const pairs = new WeakMap<object, Obj>();
    untrack(() => sizes.forEach((size, i) => stored[i] && pairs.set(size, stored[i])));
    PAIRS.set(b, pairs);
  });
  // A size made since (or brought back by turning files on again) is matched by name.
  const baseSize = (size: Obj) =>
    (draft.baseline && PAIRS.get(draft.baseline)?.get(size)) ??
    (Array.isArray(base?.imageSizes) ? (base.imageSizes as Obj[]).find((b) => b.name === size.name) : undefined);
  const FITS: [string, () => string][] = [
    ["cover", () => t("builder.files.fit.cover")],
    ["contain", () => t("builder.files.fit.contain")],
    ["fill", () => t("builder.files.fit.fill")],
    ["inside", () => t("builder.files.fit.inside")],
    ["outside", () => t("builder.files.fit.outside")],
  ];
  const POSITIONS: [string, () => string][] = [
    ["centre", () => t("builder.files.position.centre")],
    ["top", () => t("builder.files.position.top")],
    ["right top", () => t("builder.files.position.right-top")],
    ["right", () => t("builder.files.position.right")],
    ["right bottom", () => t("builder.files.position.right-bottom")],
    ["bottom", () => t("builder.files.position.bottom")],
    ["left bottom", () => t("builder.files.position.left-bottom")],
    ["left", () => t("builder.files.position.left")],
    ["left top", () => t("builder.files.position.left-top")],
  ];
  const FORMATS = ["jpeg", "png", "webp", "avif", "gif"];
  const formatOf = (o: unknown) => (isObj(o) && typeof o.format === "string" ? o.format : "");
  const qualityOf = (o: unknown) => (isObj(o) && isObj(o.options) ? o.options.quality : undefined);
  const withQuality = (o: unknown, n: number | undefined) => withKey(o, "options", nonEmpty(withKey(isObj(o) ? o.options : undefined, "quality", n)));
  // A size's own errors by control; the rest (a size needs a width or a height) under the row.
  const sizeErrors = (i: number) => {
    const at = `upload.imageSizes.${i}`;
    const [name, width, height] = ["name", "width", "height"].map((k) => errorsAt(`${at}.${k}`));
    return { name, width, height, row: errorsAt(at).filter((m) => ![...name, ...width, ...height].includes(m)) };
  };
  async function addSize() {
    put("imageSizes", [...sizes, { name: "" }]);
    await tick();
    document.getElementById(`setting-upload.imageSizes.${sizes.length - 1}.name`)?.focus();
  }
  async function removeSize(i: number) {
    put("imageSizes", sizes.filter((_, j) => j !== i));
    refusedAt = Object.fromEntries(Object.entries(refusedAt).filter(([k]) => !k.startsWith("setting-upload.imageSizes.")));
    await tick();
    document.getElementById(`${uid}-add-size`)?.focus();
  }

  const resize = $derived(isObj(u.resizeOptions) ? u.resizeOptions : undefined);
  const setResize = (key: string, n: number | undefined) => {
    const next = withKey(resize, key, n);
    put("resizeOptions", next.width == null && next.height == null ? undefined : next);
  };
  const decoder = $derived(isObj(u.constructorOptions) ? u.constructorOptions : undefined);

  const paste = $derived(u.pasteURL === false ? "off" : isObj(u.pasteURL) ? "list" : "on");
  const allow = $derived((isObj(u.pasteURL) && Array.isArray(u.pasteURL.allowList) ? u.pasteURL.allowList : []) as Obj[]);

  const FLAGS: [string, () => string][] = [
    ["filesRequiredOnCreate", () => t("builder.files.required")],
    ["bulkUpload", () => t("builder.files.bulk")],
    ["displayPreview", () => t("builder.files.preview")],
    ["hideFileInputOnCreate", () => t("builder.files.hideInput")],
    ["hideRemoveFile", () => t("builder.files.hideRemove")],
    ["cacheTags", () => t("builder.files.cacheTags")],
  ];
  const flag = (key: string) => (u[key] === undefined || u[key] === null ? DEFAULTS[key] === true : u[key] === true);

  const stored = $derived(storedNames(s));
  const compound = $derived((Array.isArray(u.filenameCompoundIndex) ? u.filenameCompoundIndex : []) as string[]);
  const compoundErrors = $derived(errorsAt("upload.filenameCompoundIndex"));

  const storage = $derived(typeof u.storage === "string" ? u.storage : "default");
  const storages = $derived.by(() => {
    const names = limits?.storages.map((x) => x.name) ?? [];
    return names.includes(storage) ? names : [storage, ...names];
  });
  const local = $derived(limits?.storages.find((x) => x.name === storage)?.local === true);

  // R6: set in a reviewed schema file only, so never offered here.
  const guards = $derived(
    ["skipSafeFetch", "allowRestrictedFileTypes", "modifyResponseHeaders"].filter((k) => {
      const v = u[k];
      return v !== undefined && v !== null && v !== false && !(Array.isArray(v) && !v.length) && !(isObj(v) && !Object.keys(v).length);
    }),
  );
  const guardsLine = $derived(t("builder.files.guards", { options: "\u0000" }).split("\u0000"));
  const thumbErrors = $derived(errorsAt("upload.adminThumbnail"));
</script>

<label class="check"
  ><input
    id="setting-upload"
    type="checkbox"
    bind:this={hold}
    checked={on}
    aria-invalid={holdShown ? "true" : undefined}
    aria-describedby={holdShown ? `${uid}-hold` : undefined}
    onchange={(e) => {
      const want = e.currentTarget.checked;
      e.currentTarget.checked = on;
      if (want) asking = true;
      else if (refs.length) {
        refused = true;
        // Said in the builder's live region, as its other refusals are; the line stays below.
        // No builder around it (the tab drawn on its own): nothing to say it in.
        b?.say(t("builder.files.referrers", { fields: refs.map(usedAt).join(t("builder.settings.listSep")) }));
      }
      else {
        lastOn = $state.snapshot(s.upload);
        draft.set(s, "upload", undefined);
      }
    }}
  />
  {t("builder.files.hold")}</label
>
{#if holdShown}
  <p class="field-error" id="{uid}-hold">
    {#if refs.length}
      {referrersLine[0]}{#each refs as r, i (`${r.schema.slug}:${r.path}`)}{#if i}{t("builder.settings.listSep")}{/if}<a
          href={builderHref(r.schema.slug, { tab: "fields" })}>{usedAt(r)}</a
        >{/each}{referrersLine[1]}
    {/if}
    {holdErrors.join(" ")}
  </p>
{/if}

{#if asking}
  <Dialog title={t("builder.files.ask")}>
    <p>{t("builder.files.askText", { singular: inSentence(labelOf(s).singular) })}</p>
    <div class="actions">
      <button type="button" class="primary" onclick={() => answer(true)}>{t("builder.files.hold")}</button>
      <button type="button" onclick={() => answer(false)}>{t("session.cancel")}</button>
    </div>
  </Dialog>
{/if}

{#if on}
  {#if guards.length}
    <p class="hint">
      {guardsLine[0]}{#each guards as g, i (g)}{#if i}{t("builder.settings.listSep")}{/if}<code>{g}</code>{/each}{guardsLine[1]}
    </p>
  {/if}

  <fieldset class="plain" id="setting-upload.mimeTypes" tabindex="-1">
    <legend>{t("builder.files.types")}</legend>
    <ul class="ticks">
      <li>
        <!-- Any is the empty list: ticking it clears the rest, and ticking another type unticks it. -->
        <Check label={t("builder.files.any")} checked={!mimes.length} disabled={!mimes.length} onchange={() => put("mimeTypes", undefined)} />
      </li>
      {#each PRESETS as [m, label] (m)}
        <li>
          <Check
            label={label()}
            checked={mimes.includes(m)}
            onchange={(c) => put("mimeTypes", c ? [...mimes, m] : mimes.filter((x) => x !== m))}
          />
        </li>
      {/each}
    </ul>
    <ListInput
      label={t("builder.files.otherTypes")}
      list={mimes.filter((m) => !isPreset(m))}
      onwrite={(list) => put("mimeTypes", [...mimes.filter(isPreset), ...list])}
    />
    <p class="hint">{t("builder.files.typesHint")}</p>
  </fieldset>

  <div class="row">
    <Num
      id="setting-upload.filesizeLimit"
      label={t("builder.files.largest")}
      value={typeof u.filesizeLimit === "number" ? mb(u.filesizeLimit) : undefined}
      error={refusedAt["setting-upload.filesizeLimit"]}
      onwrite={(n) =>
        take(
          "setting-upload.filesizeLimit",
          n !== undefined && n < 0
            ? t("builder.files.notNegative")
            : n !== undefined && limits && n * MB > limits.maxFileSize
              ? t("builder.files.tooBig", { max: mb(limits.maxFileSize) })
              : "",
          () => put("filesizeLimit", n === undefined ? undefined : Math.round(n * MB)),
        )}
    />
    <Num
      id="setting-upload.constructorOptions.limitInputPixels"
      label={t("builder.files.decode")}
      whole
      value={decoder?.limitInputPixels}
      error={refusedAt["setting-upload.constructorOptions.limitInputPixels"]}
      onwrite={(n) =>
        take(
          "setting-upload.constructorOptions.limitInputPixels",
          atLeastOne(n) ||
            (n !== undefined && limits && n > limits.maxPixels ? t("builder.files.tooMany", { max: limits.maxPixels.toLocaleString("en") }) : ""),
          () => put("constructorOptions", nonEmpty(withKey(decoder, "limitInputPixels", n))),
        )}
    />
  </div>

  <fieldset class="plain">
    <legend>{t("builder.files.sizes")}</legend>
    {#each sizes as size, i (size)}
      {@const n = i + 1}
      {@const errs = sizeErrors(i)}
      {@const at = `setting-upload.imageSizes.${i}`}
      <fieldset class="plain size" id={at} tabindex="-1">
        <legend>{t("builder.files.size", { n })}</legend>
        <div class="row">
          <label class="stack"
            >{t("builder.files.name")}<input
              id="{at}.name"
              type="text"
              aria-invalid={errs.name.length ? "true" : undefined}
              aria-describedby={errs.name.length ? `${uid}-size-${i}-name` : undefined}
              value={typeof size.name === "string" ? size.name : ""}
              oninput={(e) => draft.set(size, "name", e.currentTarget.value)}
            /></label
          >
          <Num id="{at}.width" label={t("builder.files.width")} whole value={size.width} error={errs.width.join(" ")} onwrite={(v) => writeIn(size, baseSize(size), "width", v)} />
          <Num id="{at}.height" label={t("builder.files.height")} whole value={size.height} error={errs.height.join(" ")} onwrite={(v) => writeIn(size, baseSize(size), "height", v)} />
          <label class="stack"
            >{t("builder.files.fit")}<select
              id="{at}.fit"
              value={typeof size.fit === "string" ? size.fit : "cover"}
              onchange={(e) => writeIn(size, baseSize(size), "fit", e.currentTarget.value)}
            >
              {#each FITS as [f, label] (f)}<option value={f}>{label()}</option>{/each}
            </select></label
          >
          <label class="stack"
            >{t("builder.files.position")}<select
              id="{at}.position"
              value={typeof size.position === "string" ? size.position : ""}
              onchange={(e) => writeIn(size, baseSize(size), "position", e.currentTarget.value || undefined)}
            >
              <option value="">{t("builder.files.position.default")}</option>
              {#each POSITIONS as [p, label] (p)}<option value={p}>{label()}</option>{/each}
            </select></label
          >
          <label class="stack"
            >{t("builder.files.format")}<select
              id="{at}.formatOptions"
              value={formatOf(size.formatOptions)}
              onchange={(e) =>
                writeIn(size, baseSize(size), "formatOptions", e.currentTarget.value ? withKey(size.formatOptions, "format", e.currentTarget.value) : undefined)}
            >
              <option value="">{t("builder.files.asUploaded")}</option>
              {#each FORMATS as f (f)}<option value={f}>{f.toUpperCase()}</option>{/each}
            </select></label
          >
          {#if formatOf(size.formatOptions)}
            <Num
              id="{at}.formatOptions.options.quality"
              label={t("builder.files.quality")}
              whole
              value={qualityOf(size.formatOptions)}
              error={refusedAt[`${at}.formatOptions.options.quality`]}
              onwrite={(v) =>
                take(`${at}.formatOptions.options.quality`, quality(v), () =>
                  writeIn(size, baseSize(size), "formatOptions", withQuality(size.formatOptions, v)),
                )}
            />
          {/if}
          <Check
            id="{at}.withoutEnlargement"
            label={t("builder.files.dontEnlarge")}
            checked={size.withoutEnlargement === true}
            onchange={(c) => writeIn(size, baseSize(size), "withoutEnlargement", c || undefined)}
          />
          <button type="button" onclick={() => removeSize(i)}>{t("builder.files.removeSize", { n })}</button>
        </div>
        {#if errs.name.length}<p class="field-error" id="{uid}-size-{i}-name">{errs.name.join(" ")}</p>{/if}
        {#if errs.row.length}<p class="field-error">{errs.row.join(" ")}</p>{/if}
      </fieldset>
    {/each}
    <button type="button" id="{uid}-add-size" onclick={addSize}>{t("builder.files.addSize")}</button>
  </fieldset>

  <label
    >{t("builder.files.thumb")}<select
      id="setting-upload.adminThumbnail"
      value={typeof u.adminThumbnail === "string" ? u.adminThumbnail : ""}
      aria-invalid={thumbErrors.length ? "true" : undefined}
      aria-describedby={thumbErrors.length ? `${uid}-thumb` : undefined}
      onchange={(e) => put("adminThumbnail", e.currentTarget.value || undefined)}
    >
      <option value="">{t("builder.files.none")}</option>
      {#each sizes.filter((x) => typeof x.name === "string" && x.name) as x (x)}<option value={x.name}>{x.name}</option>{/each}
    </select></label
  >
  {#if thumbErrors.length}<p class="field-error" id="{uid}-thumb">{thumbErrors.join(" ")}</p>{/if}

  <Check id="setting-upload.crop" label={t("builder.files.crop")} checked={flag("crop")} onchange={(c) => put("crop", c)} />
  <Check id="setting-upload.focalPoint" label={t("builder.files.focal")} checked={flag("focalPoint")} onchange={(c) => put("focalPoint", c)} />

  <div class="row">
    <label class="stack"
      >{t("builder.files.outputFormat")}<select
        id="setting-upload.formatOptions"
        value={formatOf(u.formatOptions)}
        onchange={(e) => put("formatOptions", e.currentTarget.value ? withKey(u.formatOptions, "format", e.currentTarget.value) : undefined)}
      >
        <option value="">{t("builder.files.asUploaded")}</option>
        {#each FORMATS as f (f)}<option value={f}>{f.toUpperCase()}</option>{/each}
      </select></label
    >
    {#if formatOf(u.formatOptions)}
      <Num
        id="setting-upload.formatOptions.options.quality"
        label={t("builder.files.quality")}
        whole
        value={qualityOf(u.formatOptions)}
        error={refusedAt["setting-upload.formatOptions.options.quality"]}
        onwrite={(v) => take("setting-upload.formatOptions.options.quality", quality(v), () => put("formatOptions", withQuality(u.formatOptions, v)))}
      />
    {/if}
  </div>

  <fieldset class="plain" id="setting-upload.resizeOptions" tabindex="-1">
    <legend>{t("builder.files.resize")}</legend>
    <div class="row">
      {#each ["width", "height"] as side (side)}
        {@const id = `setting-upload.resizeOptions.${side}`}
        <Num
          {id}
          label={side === "width" ? t("builder.files.width") : t("builder.files.height")}
          whole
          value={resize?.[side]}
          error={refusedAt[id]}
          onwrite={(v) => take(id, atLeastOne(v), () => setResize(side, v))}
        />
      {/each}
    </div>
  </fieldset>

  <!-- Back on, a stored threshold and background come back with it. -->
  <Check
    id="setting-upload.trimOptions"
    label={t("builder.files.trim")}
    checked={isObj(u.trimOptions)}
    onchange={(c) => put("trimOptions", c ? (isObj(base?.trimOptions) ? structuredClone($state.snapshot(base.trimOptions)) : {}) : undefined)}
  />
  <Check id="setting-upload.withMetadata" label={t("builder.files.metadata")} checked={u.withMetadata === true} onchange={(c) => put("withMetadata", c)} />

  <div class="row">
    <label class="stack"
      >{t("builder.files.paste")}<select
        id="setting-upload.pasteURL"
        value={paste}
        onchange={(e) => {
          const v = e.currentTarget.value;
          put("pasteURL", v === "off" ? false : v === "on" ? true : { allowList: allow });
        }}
      >
        <option value="off">{t("builder.files.paste.off")}</option>
        <option value="on">{t("builder.files.paste.on")}</option>
        <option value="list">{t("builder.files.paste.list")}</option>
      </select></label
    >
    {#if paste === "list"}
      <ListInput
        id="setting-upload.pasteURL.allowList"
        label={t("builder.files.hosts")}
        list={allow.map((p) => String(p.hostname ?? ""))}
        onwrite={(names) => put("pasteURL", { allowList: names.map((h) => allow.find((p) => p.hostname === h) ?? { hostname: h }) })}
      />
    {/if}
  </div>

  {#each FLAGS as [key, label] (key)}
    <Check id="setting-upload.{key}" label={label()} checked={flag(key)} onchange={(c) => put(key, c)} />
  {/each}

  {#if stored.length}
    <fieldset
      class="plain"
      id="setting-upload.filenameCompoundIndex"
      tabindex="-1"
      aria-describedby={compoundErrors.length ? `${uid}-compound` : undefined}
    >
      <legend>{t("builder.files.unique")}</legend>
      <ul class="ticks">
        {#each stored as f (f)}
          <li>
            <Check
              label={fieldLabel(f as Field)}
              checked={compound.includes(f.name as string)}
              onchange={(c) => {
                const next = c ? [...compound, f.name as string] : compound.filter((x) => x !== f.name);
                put("filenameCompoundIndex", next.length ? next : undefined);
              }}
            />
          </li>
        {/each}
      </ul>
      {#if compoundErrors.length}<p class="field-error" id="{uid}-compound">{compoundErrors.join(" ")}</p>{/if}
    </fieldset>
  {/if}

  <label
    >{t("builder.files.storage")}<select
      id="setting-upload.storage"
      value={storage}
      onchange={(e) => {
        const name = e.currentTarget.value;
        put("storage", name);
        // A local storage keeps its files locally (collections.rs refuses it off).
        if (limits?.storages.find((x) => x.name === name)?.local) put("disableLocalStorage", undefined);
      }}
    >
      {#each storages as name (name)}<option value={name}>{name}</option>{/each}
    </select></label
  >
  <!-- No id: the server refuses it at upload.storage (collections.rs), and it's often disabled. -->
  <Check
    label={t("builder.files.local")}
    checked={u.disableLocalStorage !== true}
    disabled={local && u.disableLocalStorage !== true}
    onchange={(c) => put("disableLocalStorage", !c)}
  />
  <label
    >{t("builder.files.staticDir")}<input
      id="setting-upload.staticDir"
      type="text"
      value={typeof u.staticDir === "string" ? u.staticDir : ""}
      oninput={(e) => put("staticDir", e.currentTarget.value || undefined)}
    /></label
  >
{/if}

<style>
  .check {
    display: flex;
    gap: 0.5rem;
    align-items: center;
    font-weight: 400;
  }
  .check input {
    width: 1.125rem;
    height: 1.125rem;
    margin: 0;
  }
  .row {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem 1rem;
    align-items: end;
  }
  .stack {
    display: grid;
    gap: 0.25rem;
    margin: 0;
  }
  .stack select,
  .stack input {
    width: auto;
  }
  .size {
    margin-bottom: 0.75rem;
  }
  /* As the section's own inputs: capped, not the full width. */
  .plain > :global(label > input) {
    display: block;
    max-width: 32rem;
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem;
    margin-top: 1rem;
  }
</style>
