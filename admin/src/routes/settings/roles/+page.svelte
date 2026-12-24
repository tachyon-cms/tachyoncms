<script lang="ts">
  // Roles (D10): every role in words, with how many people hold it. Without the users ability
  // it's D2's refusal, and nothing is fetched.
  import { tick } from "svelte";
  import { ApiError } from "#lib/api/errors.ts";
  import { t } from "#lib/i18n/t.ts";
  import { builderHref, usersHref } from "#lib/nav.ts";
  import { labelOf } from "#lib/schema/labels.ts";
  import { errorText, session, type Problem } from "#lib/session.svelte.ts";
  import Banner from "#lib/ui/Banner.svelte";
  import Skeleton from "#lib/ui/Skeleton.svelte";
  import Table from "#lib/ui/Table.svelte";
  import Confirm from "#lib/users/Confirm.svelte";
  import NoUsers from "#lib/users/NoUsers.svelte";
  import RoleDialog from "#lib/users/RoleDialog.svelte";
  import { deleteRole, grantable, listRoles, rolesText, roleWords, rulesNaming, type Role } from "#lib/users/roles.ts";

  const allowed = $derived(!!session.access?.users);
  let roles = $state<Role[]>();
  let heading = $state<HTMLElement>();
  let main = $state<HTMLElement>();
  let failed = $state<Problem>();
  // The role dialog (D11; null adds one) or the delete confirm (D12), and the button that opened
  // it: a click doesn't focus one in Safari.
  let open = $state<{ role: Role | null; opener: HTMLElement }>();
  let deleting = $state<{ role: Role; opener: HTMLElement }>();
  let busy = $state(false);
  let refused = $state<Problem>();
  let said = $state("");
  // The delete out, aborted when its confirm goes (a write held for re-sign-in is never sent after).
  let ctl: AbortController | undefined;
  $effect(() => () => ctl?.abort());
  // Abilities not known: none beyond reading, so the dialog offers only what anyone may give.
  const me = $derived(session.me && { role: session.me.role, abilities: session.me.abilities ?? { content: "read" as const, schemas: false, users: false } });
  // The skeleton's words (D20) are in roles.json, which can arrive before the list.
  let worded = $state(false);
  // Bumped by a save, so the list is read again.
  let reads = $state(0);
  $effect(() => {
    // A refusal from before the access changed says nothing about the access now.
    failed = undefined;
    if (!allowed) return;
    void reads;
    const ctl = new AbortController();
    rolesText().then(() => (worded = true), () => {});
    // With roles.json (C11), so no row shows before its words can.
    Promise.all([listRoles(ctl.signal), rolesText()]).then(
      ([r]) => {
        const again = !!roles;
        roles = r;
        // A re-read can take the focused control with it (an access change swaps the page);
        // focus then lands on the heading rather than the whole page (WCAG 2.4.3), as on the list.
        if (again) void tick().then(() => document.activeElement === document.body && heading?.focus({ preventScroll: true }));
      },
      (e: unknown) => {
        if (!ctl.signal.aborted) failed = errorText(e);
      },
    );
    return () => ctl.abort();
  });
  // Access lost while here (your own role, D19) takes the focused control with the page: the
  // permission text's heading gets it, not the whole page.
  let had = false;
  $effect(() => {
    if (had && !allowed) void tick().then(() => document.activeElement === document.body && main?.querySelector<HTMLElement>("h1")?.focus());
    had = allowed;
  });

  /** Emptied first, so the same sentence twice in a row is read out twice. */
  async function announce(text: string) {
    said = "";
    await tick();
    said = text;
  }
  const custom = $derived(roles?.filter((r) => !r.builtin) ?? []);
  const columns = $derived(
    roles && [
      { key: "name", label: t("roles.col.name") },
      { key: "what", label: t("roles.col.what") },
      { key: "people", label: t("roles.col.people") },
    ],
  );
  // D12: only a Schemas holder's list has the rules; anyone else hears the server's 409.
  const ruledBy = (r: Role) => (session.access?.schemas ? rulesNaming(session.schemas, r.slug) : undefined);

  async function remove() {
    const r = deleting!.role;
    [busy, refused] = [true, undefined];
    ctl = new AbortController();
    try {
      await deleteRole(r.slug, ctl.signal);
    } catch (e) {
      if (e instanceof DOMException && e.name === "AbortError") return;
      // Deleted in another tab: it's gone either way. Any other refusal is the server's own sentence.
      if (!(e instanceof ApiError && e.status === 404)) {
        [busy, refused] = [false, errorText(e)];
        return;
      }
    }
    const next = custom[custom.findIndex((x) => x.slug === r.slug) + 1]?.slug;
    // The list is read before the confirm closes, so its button is gone by then: neither the
    // confirm nor the browser's own <dialog> close can put focus back on it after ours (WebKit).
    try {
      roles = await listRoles(ctl.signal);
    } catch (e) {
      if (e instanceof DOMException && e.name === "AbortError") return;
      reads++; // the effect's read says what went wrong
    }
    [busy, deleting] = [false, undefined];
    await tick();
    // D22: the next row's first action, else the heading.
    ((next && main?.querySelector<HTMLElement>(`[data-role="${next}"]`)) || heading)?.focus({ preventScroll: true });
    await announce(t("roles.deleted", { name: r.name }));
  }
</script>

<svelte:head>
  <title>{t("nav.roles")} · {t("app.title")}</title>
</svelte:head>

{#snippet table(caption: string, rows: Role[], actions = false)}
  <Table label={caption} {caption} columns={actions ? [...(columns ?? []), { key: "action", label: "" }] : (columns ?? [])} {rows} key={(r) => r.slug}>
    {#snippet row(r: Role)}
      <th scope="row">{r.name}</th>
      <td>{roleWords(r)}</td>
      <!-- The Users list can't filter by role yet, so each count opens it whole. -->
      <td>{#if r.holders !== undefined}<a href={usersHref()}>{t("roles.people", { count: r.holders })}</a>{/if}</td>
      {#if actions}
        {@const rule = ruledBy(r)}
        <td>
          {#if me && grantable(me, r)}
            <div class="row-actions">
              <button type="button" data-role={r.slug} onclick={(e) => (open = { role: r, opener: e.currentTarget })}>{t("roles.editRow")} <span class="vh">{r.name}</span></button>
              {#if r.holders}
                {t("roles.held", { count: r.holders })}
              {:else if rule}
                {@const [before, after] = t("roles.ruled").split("{label}")}
                <span>{before}<a href={builderHref(rule.schema.slug, { tab: "settings" })}>{labelOf(rule.schema).plural}</a>{after}</span>
              {:else}
                <button type="button" onclick={(e) => ([deleting, refused] = [{ role: r, opener: e.currentTarget }, undefined])}
                  >{t("roles.delete")} <span class="vh">{r.name}</span></button
                >
              {/if}
            </div>
          {:else if me}
            <!-- Past your reach (D9): read-only, as the server would refuse a change. -->
            <button type="button" data-role={r.slug} onclick={(e) => (open = { role: r, opener: e.currentTarget })}>{t("roles.view")} <span class="vh">{r.name}</span></button>
          {/if}
        </td>
      {/if}
    {/snippet}
  </Table>
{/snippet}

<main bind:this={main}>
  {#if !allowed}
    <NoUsers ownAccount={false} heading={t("nav.roles")} />
  {:else}
    <div class="head">
      <h1 tabindex="-1" bind:this={heading}>{t("nav.roles")}</h1>
      {#if roles}<button type="button" onclick={(e) => (open = { role: null, opener: e.currentTarget })}>{t("roles.add")}</button>{/if}
    </div>
    {#if failed}
      <Banner text={failed.text} requestId={failed.requestId} />
    {:else if roles}
      {@const [before, after] = t("roles.none").split("{add}")}
      <p>{t("roles.lead")}</p>
      {@render table(t("roles.builtIn"), roles.filter((r) => r.builtin))}
      {#if custom.length}
        {@render table(t("roles.custom"), custom, true)}
      {:else}
        <p>{before}<button type="button" onclick={(e) => (open = { role: null, opener: e.currentTarget })}>{t("roles.add")}</button>{after}</p>
      {/if}
    {:else}
      <Skeleton label={worded ? t("roles.loading") : ""} rows={4} />
    {/if}
  {/if}
  <!-- Always mounted, so what happened is read out. -->
  <p role="status" class="vh">{said}</p>
</main>
{#if open && me}
  <RoleDialog
    role={open.role}
    {me}
    opener={open.opener}
    onsaved={(saved) => {
      const added = !open?.role;
      open = undefined;
      // Your own role: read the list once its new access is in, so a lost Users ability shows
      // the permission text, never a refused read's banner first.
      void (saved?.refreshed ?? Promise.resolve()).then(() => reads++);
      if (saved) void announce(added ? t("roles.added", { name: saved.name }) : t("roles.saved", { name: saved.name }));
    }}
    oncancel={(tried) => {
      open = undefined;
      // A refused write may mean the list is out of date (a role gone or changed elsewhere).
      if (tried) reads++;
    }}
  />
{/if}
{#if deleting}
  {@const name = deleting.role.name}
  <Confirm
    title={t("roles.deleteTitle", { name })}
    action={t("roles.deleteRole", { name })}
    danger
    {busy}
    problem={refused}
    opener={deleting.opener}
    onconfirm={remove}
    oncancel={() => {
      ctl?.abort();
      // Refused (someone holds it now, say): the counts on screen were out of date.
      if (refused) reads++;
      [busy, deleting] = [false, undefined];
    }}
  >
    <p>{t("roles.deleteBody")}</p>
  </Confirm>
{/if}

<style>
  main {
    display: grid;
    gap: 1rem;
    align-content: start;
    padding: 1.5rem 1rem;
  }
  .head {
    display: flex;
    gap: 0.75rem;
    align-items: center;
  }
  h1,
  p {
    margin: 0;
  }
  h1 {
    font-size: 1.5rem;
  }
</style>
