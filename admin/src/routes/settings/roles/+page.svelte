<script lang="ts">
  // Roles (D10): every role in words, with how many people hold it. Without the users ability
  // it's D2's refusal, and nothing is fetched.
  import { tick } from "svelte";
  import { t } from "#lib/i18n/t.ts";
  import { usersHref } from "#lib/nav.ts";
  import { errorText, session, type Problem } from "#lib/session.svelte.ts";
  import Banner from "#lib/ui/Banner.svelte";
  import Table from "#lib/ui/Table.svelte";
  import NoUsers from "#lib/users/NoUsers.svelte";
  import RoleDialog from "#lib/users/RoleDialog.svelte";
  import { listRoles, rolesText, roleWords, type Role } from "#lib/users/roles.ts";

  const allowed = $derived(!!session.access?.users);
  let roles = $state<Role[]>();
  let heading = $state<HTMLElement>();
  let failed = $state<Problem>();
  // Add role's dialog (D11), and the button that opened it: a click doesn't focus one in Safari.
  let adding = $state<{ opener: HTMLElement }>();
  // Abilities not known: none beyond reading, so the dialog offers only what anyone may give.
  const me = $derived(session.me && { role: session.me.role, abilities: session.me.abilities ?? { content: "read" as const, schemas: false, users: false } });
  // Bumped by a save, so the list is read again.
  let reads = $state(0);
  $effect(() => {
    if (!allowed) return;
    void reads;
    const ctl = new AbortController();
    // With roles.json (C11), so no row shows before its words can.
    Promise.all([listRoles(ctl.signal), rolesText()]).then(
      ([r]) => {
        const again = !!roles;
        roles = r;
        failed = undefined;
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
  const custom = $derived(roles?.filter((r) => !r.builtin) ?? []);
  const columns = $derived(
    roles && [
      { key: "name", label: t("roles.col.name") },
      { key: "what", label: t("roles.col.what") },
      { key: "people", label: t("roles.col.people") },
    ],
  );
</script>

<svelte:head>
  <title>{t("nav.roles")} · {t("app.title")}</title>
</svelte:head>

{#snippet table(caption: string, rows: Role[])}
  <Table label={caption} {caption} columns={columns ?? []} {rows} key={(r) => r.slug}>
    {#snippet row(r: Role)}
      <th scope="row">{r.name}</th>
      <td>{roleWords(r)}</td>
      <!-- The Users list can't filter by role yet, so each count opens it whole. -->
      <td>{#if r.holders !== undefined}<a href={usersHref()}>{t("roles.people", { count: r.holders })}</a>{/if}</td>
    {/snippet}
  </Table>
{/snippet}

<main>
  {#if !allowed}
    <NoUsers ownAccount={false} heading={t("nav.roles")} />
  {:else}
    <div class="head">
      <h1 tabindex="-1" bind:this={heading}>{t("nav.roles")}</h1>
      {#if roles}<button type="button" onclick={(e) => (adding = { opener: e.currentTarget })}>{t("roles.add")}</button>{/if}
    </div>
    {#if failed}
      <Banner text={failed.text} requestId={failed.requestId} />
    {:else if roles}
      {@const [before, after] = t("roles.none").split("{add}")}
      <p>{t("roles.lead")}</p>
      {@render table(t("roles.builtIn"), roles.filter((r) => r.builtin))}
      {#if custom.length}
        {@render table(t("roles.custom"), custom)}
      {:else}
        <p>{before}<button type="button" onclick={(e) => (adding = { opener: e.currentTarget })}>{t("roles.add")}</button>{after}</p>
      {/if}
    {/if}
  {/if}
</main>
{#if adding && me}
  <RoleDialog
    role={null}
    {me}
    opener={adding.opener}
    onsaved={() => {
      adding = undefined;
      reads++;
    }}
    oncancel={() => (adding = undefined)}
  />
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
