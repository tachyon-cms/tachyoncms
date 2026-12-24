<script lang="ts">
  // Add or edit a role (D11): a name, its slug (fixed once saved: there's no rename) and what it
  // can do. A manager gives no more than their own role can (may_grant); a role that does more
  // opens read-only. Its words are roles.json's: the caller awaits rolesText() first (C12).
  import { onMount, tick } from "svelte";
  import { ApiError } from "#lib/api/errors.ts";
  import { t } from "#lib/i18n/t.ts";
  import { errorText, refreshAccess } from "#lib/session.svelte.ts";
  import Banner from "#lib/ui/Banner.svelte";
  import Dialog from "#lib/ui/Dialog.svelte";
  import { addRole, changeRole, checkRole, covers, deriveSlug, grantable, type Abilities, type Me, type Role } from "./roles.ts";

  let {
    role,
    me,
    onsaved,
    oncancel,
    opener,
  }: {
    /** The custom role to edit; null to add one. */
    role: Role | null;
    me: Me;
    /** The role saved, by its name; `refreshed` settles once your own role's new access is in
     * (D19): a list read before then would be refused. Nothing when it had gone meanwhile. */
    onsaved: (saved?: { name: string; refreshed?: Promise<void> }) => void;
    /** `tried`: the server refused a save, so what the list shows may be out of date. */
    oncancel: (tried: boolean) => void;
    /** What gets focus back on close; else whatever had focus when it opened (D22). */
    opener?: HTMLElement;
  } = $props();
  const id = $props.id();
  // svelte-ignore state_referenced_locally (the dialog edits one role for its life)
  const editing = role;
  // svelte-ignore state_referenced_locally (the opener when it opened, on purpose)
  const back = opener ?? (document.activeElement as HTMLElement | null);

  let name = $state(editing?.name ?? "");
  // Typed by hand, or frozen by a save: the name no longer moves it.
  let typed = $state<string>();
  const slug = $derived(editing?.slug ?? typed ?? deriveSlug(name));
  let slugInput = $state(false);
  let abilities = $state<Abilities>(editing ? { ...editing.abilities } : { content: "read", schemas: false, users: false });
  // D9: past what the manager's own role can do, as covers (and the server) decide.
  const NONE: Abilities = { content: "read", schemas: false, users: false };
  const allowed = (more: Partial<Abilities>) => me.role === "admin" || covers(me.abilities, { ...NONE, ...more });
  // Built-in roles are never changed (D10); one past your reach only by an Admin.
  const fixed = $derived(!!editing && (editing.builtin || !grantable(me, editing)));
  const CONTENT = [
    ["read", t("roles.dialog.read"), t("roles.dialog.readAbout")],
    ["own", t("roles.dialog.own"), t("roles.dialog.ownAbout")],
    ["all", t("roles.dialog.all"), t("roles.dialog.allAbout")],
  ] as const;
  const BOXES = [
    ["schemas", t("roles.dialog.schemas"), t("roles.dialog.schemasAbout")],
    ["users", t("roles.dialog.users"), t("roles.dialog.usersAbout")],
  ] as const;
  const limited = $derived(!fixed && [...CONTENT.map(([v]) => ({ content: v })), { schemas: true }, { users: true }].some((m) => !allowed(m)));

  let errors = $state<{ name?: string; slug?: string; other?: string; requestId?: string }>({});
  let busy = $state(false);
  let tried = false;
  const cancel = () => oncancel(tried);
  // Unticking Users on the role you hold: you'd be locked out of this screen (D19).
  const lockout = $derived(!fixed && editing?.slug === me.role && !abilities.users);
  // The write held for re-sign-in: closing or leaving aborts it, so it's never sent after (step 8).
  let ctl: AbortController | undefined;
  $effect(() => () => {
    ctl?.abort();
    if (back?.isConnected) back.focus();
  });
  // D22: the first field takes the first focus, not the dialog's [×].
  onMount(() => {
    if (!fixed) void show("name");
  });

  async function show(what: "name" | "slug" | "other") {
    if (what === "slug") slugInput = true;
    await tick();
    document.getElementById(`${id}-${what}`)?.focus();
  }

  async function change() {
    typed = slug;
    await show("slug");
  }

  async function save(e: SubmitEvent) {
    e.preventDefault();
    if (busy || fixed) return;
    // A missing name, not the empty slug it makes, is what's wrong.
    const found = checkRole(slug, name).filter((x) => x.path === "name" || slugInput || !!name.trim());
    // may_grant: only an Admin gives the admin role, so only one may name a role that.
    if (!editing && slug === "admin" && me.role !== "admin") found.push({ path: "slug", message: t("roles.dialog.adminSlug") });
    errors = Object.fromEntries(found.map((x) => [x.path, x.message]));
    if (found.length) return void show(found[0]!.path);
    // Sent: the name no longer moves the slug.
    if (!editing) typed = slug;
    busy = true;
    ctl?.abort();
    ctl = new AbortController();
    try {
      const body = { name: name.trim(), abilities: { ...abilities } };
      if (editing) await changeRole(editing.slug, body, ctl.signal);
      else await addRole({ slug, ...body }, ctl.signal);
      // D19: your own role changed under you. The answer isn't `me`: the session reloads it.
      onsaved({ name: body.name, refreshed: editing?.slug === me.role ? refreshAccess().catch(() => {}) : undefined });
    } catch (err) {
      if (err instanceof DOMException && err.name === "AbortError") return;
      tried = true;
      // D20: a role deleted meanwhile goes from the list, which reloads.
      if (editing && err instanceof ApiError && err.status === 404) return onsaved();
      const fields = err instanceof ApiError && err.status === 422 ? err.errors.filter((x) => x.path === "name" || x.path === "slug") : [];
      const p = errorText(err);
      // 409: the slug is taken. 422: on its input. Anything else: the server's sentence.
      errors =
        err instanceof ApiError && err.status === 409 && !editing
          ? { slug: p.text }
          : fields.length
            ? Object.fromEntries(fields.map((x) => [x.path, x.message]))
            : { other: p.text, requestId: p.requestId };
      void show(errors.slug ? "slug" : errors.name ? "name" : "other");
    } finally {
      busy = false;
    }
  }
  const ids = (...list: (string | false)[]) => list.filter(Boolean).join(" ") || undefined;
</script>

<Dialog title={fixed ? t("roles.viewTitle") : editing ? t("roles.edit") : t("roles.add")} wide describedby={fixed ? `${id}-fixed` : undefined} ondismiss={busy ? undefined : cancel}>
  <form novalidate onsubmit={save}>
    <label for="{id}-name">{t("roles.dialog.name")}</label>
    <input
      id="{id}-name"
      type="text"
      autocomplete="off"
      readonly={fixed}
      bind:value={name}
      aria-invalid={errors.name ? "true" : undefined}
      aria-describedby={ids(!!errors.name && `${id}-name-err`)}
    />
    {#if errors.name}<p id="{id}-name-err" class="field-error">{errors.name}</p>{/if}

    {#if slugInput}
      <label for="{id}-slug">{t("roles.dialog.slug")}</label>
      <input
        id="{id}-slug"
        type="text"
        autocomplete="off"
        spellcheck="false"
        bind:value={() => slug, (v) => (typed = v)}
        aria-invalid={errors.slug ? "true" : undefined}
        aria-describedby={ids(`${id}-slug-note`, !!errors.slug && `${id}-slug-err`)}
      />
    {:else}
      <p><strong>{t("roles.dialog.slug")}</strong> <code>{slug}</code>
        {#if !editing}<button type="button" aria-label={t("roles.dialog.changeSlug")} onclick={change}>{t("roles.dialog.change")}</button>{/if}</p>
    {/if}
    {#if !editing}<p id="{id}-slug-note" class="hint">{t("roles.dialog.slugNote")}</p>{/if}
    {#if errors.slug}<p id="{id}-slug-err" class="field-error">{errors.slug}</p>{/if}

    <fieldset class="bare">
      <legend>{t("roles.dialog.content")}</legend>
      {#each CONTENT as [v, words, about] (v)}
        {@const past = !fixed && !allowed({ content: v })}
        <label
          ><input type="radio" name="{id}-content" value={v} bind:group={abilities.content} disabled={fixed || past} aria-describedby={ids(`${id}-${v}`, past && `${id}-limit`)} />
          {words}</label
        >
        <p id="{id}-{v}" class="hint">{about}</p>
      {/each}
    </fieldset>
    <fieldset class="bare">
      <legend class="vh">{t("roles.dialog.more")}</legend>
      {#each BOXES as [k, words, about] (k)}
        {@const past = !fixed && !allowed({ [k]: true })}
        <label
          ><input type="checkbox" bind:checked={abilities[k]} disabled={fixed || past} aria-describedby={ids(`${id}-${k}`, past && `${id}-limit`, k === "users" && lockout && `${id}-lockout`)} />
          {words}</label
        >
        <p id="{id}-{k}" class="hint">{about}</p>
      {/each}
    </fieldset>
    {#if lockout}<p id="{id}-lockout" class="hint">{t("roles.dialog.lockout")}</p>{/if}
    {#if limited}<p id="{id}-limit" class="hint">{t("roles.dialog.limit")}</p>{/if}
    {#if fixed}<p id="{id}-fixed" class="hint">{editing?.builtin ? t("roles.dialog.builtin") : t("roles.dialog.adminOnly")}</p>{/if}
    <p class="hint">{t("roles.dialog.rules")}</p>

    {#if errors.other}
      <div id="{id}-other" tabindex="-1"><Banner text={errors.other} requestId={errors.requestId} /></div>
    {/if}
    {#if !fixed && editing?.holders}<p id="{id}-changes" class="hint">{t("roles.dialog.changes", { count: editing.holders })}</p>{/if}
    <div class="buttons">
      <button type="button" disabled={busy} onclick={cancel}>{t("session.cancel")}</button>
      {#if !fixed}
        <button type="submit" class="primary" disabled={busy} aria-describedby={ids(!!editing?.holders && `${id}-changes`, lockout && `${id}-lockout`)}>{busy ? t("edit.saving") : editing ? t("edit.save") : t("roles.add")}</button>
      {/if}
    </div>
  </form>
</Dialog>
