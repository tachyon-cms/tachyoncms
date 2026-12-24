<script lang="ts">
  // Add an API key (D16): a name, what the key can do as ticks (or everything, for whoever
  // manages users), and when it ends. The caller sends it and hands back the server's errors.
  import { tick } from "svelte";
  import type { SummaryItem } from "#lib/form/errors.ts";
  import { t } from "#lib/i18n/t.ts";
  import { globalHref, listHref, navItems } from "#lib/nav.ts";
  import { labelOf } from "#lib/schema/labels.ts";
  import { session, type Schema } from "#lib/session.svelte.ts";
  import Banner from "#lib/ui/Banner.svelte";
  import Dialog from "#lib/ui/Dialog.svelte";
  import ErrorSummary from "#lib/ui/ErrorSummary.svelte";
  import Table from "#lib/ui/Table.svelte";
  import { expiresAt, implied, scopesFrom, type Column, type Expiry, type Ticks } from "./scopes.ts";

  let {
    busy,
    errors,
    onsubmit,
    oncancel,
  }: {
    busy: boolean;
    /** The server's 422 messages by path; any other refusal under `""`. */
    errors: Map<string, string[]>;
    onsubmit: (body: { name: string; scopes: string[]; expiresAt?: string }) => void;
    oncancel: () => void;
  } = $props();
  // Focus goes back to the opener on close (D22): the caller's, as it knows which button that was.
  const id = $props.id();

  const COLUMNS: Column[] = ["read", "readDrafts", "write", "publish", "share"];
  const HEAD: Record<Column, string> = {
    read: t("account.keys.col.read"),
    readDrafts: t("account.keys.col.readDrafts"),
    write: t("account.keys.col.write"),
    publish: t("account.keys.col.publish"),
    share: t("account.keys.col.share"),
  };
  const ABOUT: Record<Column, string> = {
    read: t("account.keys.about.read"),
    readDrafts: t("account.keys.about.readDrafts"),
    write: t("account.keys.about.write"),
    publish: t("account.keys.about.publish"),
    share: t("account.keys.about.share"),
  };
  const EXPIRY: [string, string][] = [
    ["never", t("account.keys.expiry.never")],
    ["30", t("account.keys.expiry.30")],
    ["90", t("account.keys.expiry.90")],
    ["365", t("account.keys.expiry.365")],
    ["date", t("account.keys.expiry.date")],
  ];
  // What content without drafts can't have: its cells show "—".
  const DRAFTS_ONLY: Column[] = ["readDrafts", "publish", "share"];
  const hrefOf = (s: Schema) => (s.kind === "global" ? globalHref(s.slug) : listHref(s.slug));
  // All content first, then what you can read (the session's schemas are pruned to that) in
  // sidebar order; a hidden one, which the sidebar leaves out, goes last.
  const rows = $derived.by(() => {
    const order: string[] = navItems(session.schemas, session.access).map((i) => i.href);
    const at = (s: Schema) => (order.includes(hrefOf(s)) ? order.indexOf(hrefOf(s)) : order.length);
    const content = session.schemas
      .filter(({ schema: s, builtin }) => !builtin && s.kind !== "block" && s.slug !== "users" && s.slug !== "folders")
      .map((e) => e.schema)
      .sort((a, b) => at(a) - at(b))
      .map((s) => ({ slug: s.slug, label: s.kind === "global" ? labelOf(s).singular : labelOf(s).plural, drafts: !!s.versions?.drafts }));
    return [{ slug: "*", label: t("account.keys.allRow"), drafts: true }, ...content];
  });

  let name = $state("");
  let ticks = $state<Ticks>({});
  let mode = $state<"ticks" | "admin">("ticks");
  // Offered only to whoever manages users (the server's rule); losing that meanwhile drops it.
  const admin = $derived(mode === "admin" && !!session.access?.users);
  let expiry = $state("90");
  let date = $state("");
  // This form's own checks, until the next send; then the server's errors show.
  let local = $state<Map<string, string[]>>();
  const shown = $derived(local ?? errors);
  const err = (path: string) => shown.get(path)?.join(" ");
  let summary = $state<HTMLElement>();
  let refusal = $state<HTMLElement>();
  // The first box that isn't implied (All content's Write never is), so the summary's link can focus it.
  const firstOpen = $derived(
    rows.flatMap((r, i) => COLUMNS.filter((c) => (r.drafts || !DRAFTS_ONLY.includes(c)) && !implied(ticks, r.slug, c)).map((c) => `${id}-${i}-${c}`))[0],
  );
  const target = (path: string) =>
    path === "name" ? `${id}-name` : path === "scopes" ? (admin ? `${id}-admin` : firstOpen) : expiry === "date" ? `${id}-date` : `${id}-expires`;
  const LABELS: Record<string, string> = { name: t("account.keys.name"), scopes: t("account.keys.what"), expiresAt: t("account.keys.expires") };
  const items = $derived<SummaryItem[]>(
    Object.keys(LABELS)
      .filter((p) => err(p))
      .map((p) => ({ label: LABELS[p], message: err(p)!, target: target(p) })),
  );
  // A refusal, the form's or the server's, moves focus to the summary so it's read out. Only a
  // new refusal: changing the expiry or the admin choice meanwhile mustn't move it.
  $effect(() => {
    // A refusal with nothing to fix in a field (a 403) focuses its banner, so focus isn't left on a disabled button.
    if (shown.size) void tick().then(() => (summary?.isConnected ? summary : refusal)?.focus());
  });

  const described = (...ids: (string | false)[]) => ids.filter(Boolean).join(" ") || undefined;

  function submit(e: SubmitEvent) {
    e.preventDefault();
    if (busy) return;
    const found: [string, string[]][] = [];
    const scopes = admin ? ["admin"] : scopesFrom(ticks);
    if (!name.trim()) found.push(["name", [t("account.keys.nameRequired")]]);
    if (!scopes.length) found.push(["scopes", [t("account.keys.pick")]]);
    let at: string | undefined;
    if (expiry === "date" && !date) found.push(["expiresAt", [t("account.keys.dateRequired")]]);
    else
      try {
        at = expiresAt(expiry === "never" ? "never" : expiry === "date" ? { date } : (Number(expiry) as Expiry));
      } catch {
        found.push(["expiresAt", [t("account.keys.datePast")]]);
      }
    local = found.length ? new Map(found) : undefined;
    if (found.length) return;
    // Never means no expiresAt at all: the server reads "" as a bad date.
    onsubmit({ name: name.trim(), scopes, ...(at ? { expiresAt: at } : {}) });
  }
</script>

<Dialog title={t("account.keys.title")} wide>
  <form novalidate onsubmit={submit}>
    {#if items.length}<ErrorSummary {items} bind:element={summary} onreveal={(to) => document.getElementById(to)?.focus()} />{/if}
    <label for="{id}-name">{t("account.keys.name")}</label>
    <input
      id="{id}-name"
      type="text"
      autocomplete="off"
      bind:value={name}
      aria-invalid={err("name") ? "true" : undefined}
      aria-describedby={err("name") ? `${id}-name-err` : undefined}
    />
    {#if err("name")}<p id="{id}-name-err" class="field-error">{err("name")}</p>{/if}

    <fieldset class="bare" aria-describedby={err("scopes") ? `${id}-scopes-err` : undefined}>
      <legend>{t("account.keys.what")}</legend>
      {#if err("scopes")}<p id="{id}-scopes-err" class="field-error">{err("scopes")}</p>{/if}
      {#if session.access?.users}
        <label><input type="radio" name="{id}-mode" bind:group={mode} value="ticks" /> {t("account.keys.ticksOnly")}</label>
        <label><input id="{id}-admin" type="radio" name="{id}-mode" bind:group={mode} value="admin" aria-describedby="{id}-admin-note" /> {t("account.keys.adminChoice")}</label>
        <p id="{id}-admin-note" class="hint">{t("account.keys.adminWarning")}</p>
      {/if}
      {#if !admin}
        <Table
          label={t("account.keys.grid")}
          columns={[{ key: "content", label: t("account.keys.content") }, ...COLUMNS.map((c) => ({ key: c, label: HEAD[c] }))]}
          rows={rows.map((r, i) => ({ ...r, i }))}
          key={(r) => r.slug}
        >
          {#snippet row(r)}
            <th scope="row">{r.label}</th>
            {#each COLUMNS as c (c)}
              <td>
                {#if r.drafts || !DRAFTS_ONLY.includes(c)}
                  {@const included = implied(ticks, r.slug, c)}
                  <input
                    id="{id}-{r.i}-{c}"
                    type="checkbox"
                    aria-label={t("account.keys.tick", { content: r.label, column: HEAD[c] })}
                    aria-describedby={described(`${id}-about-${c}`, included && `${id}-included`)}
                    checked={included || !!ticks[r.slug]?.[c]}
                    disabled={included}
                    onchange={(e) => ((ticks[r.slug] ??= {})[c] = e.currentTarget.checked)}
                  />
                {:else}
                  <span aria-hidden="true">—</span><span class="vh">{t("account.keys.noDrafts", { content: r.label })}</span>
                {/if}
              </td>
            {/each}
          {/snippet}
        </Table>
        {#each COLUMNS as c (c)}
          <p id="{id}-about-{c}" class="hint">{t("account.keys.about", { column: HEAD[c], about: ABOUT[c] })}</p>
        {/each}
        <p id="{id}-included" class="hint">{t("account.keys.included")}</p>
      {/if}
    </fieldset>

    <label for="{id}-expires">{t("account.keys.expires")}</label>
    <select
      id="{id}-expires"
      bind:value={expiry}
      aria-invalid={err("expiresAt") && expiry !== "date" ? "true" : undefined}
      aria-describedby={err("expiresAt") && expiry !== "date" ? `${id}-expires-err` : undefined}
    >
      {#each EXPIRY as [v, words] (v)}<option value={v}>{words}</option>{/each}
    </select>
    {#if expiry === "date"}
      <label for="{id}-date">{t("account.keys.date")}</label>
      <input
        id="{id}-date"
        type="date"
        bind:value={date}
        aria-invalid={err("expiresAt") ? "true" : undefined}
        aria-describedby={err("expiresAt") ? `${id}-expires-err` : undefined}
      />
    {/if}
    {#if err("expiresAt")}<p id="{id}-expires-err" class="field-error">{err("expiresAt")}</p>{/if}

    {#if err("")}
      <div tabindex="-1" bind:this={refusal}><Banner text={err("")!} /></div>
    {/if}
    <div class="buttons">
      <button type="button" disabled={busy} onclick={oncancel}>{t("session.cancel")}</button>
      <button type="submit" class="primary" disabled={busy}>{busy ? t("account.keys.sending") : t("account.keys.add")}</button>
    </div>
  </form>
</Dialog>
