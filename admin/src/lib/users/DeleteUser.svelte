<script lang="ts">
  // D8: the confirm before users are deleted, and the deletes. One user gets their own
  // dialog, which stays open on a refusal to show why; several get the bulk one, and
  // `ondone` hears each refusal for the summary.
  import { t } from "#lib/i18n/t.ts";
  import { running, trash, type Outcome } from "#lib/list/bulk.ts";
  import type { Problem } from "#lib/session.svelte.ts";
  import Confirm from "./Confirm.svelte";
  import { USERS } from "./users.ts";

  let {
    users,
    ondone,
    oncancel,
  }: { users: { id: string; name: string; email: string }[]; ondone: (out: Outcome) => void; oncancel: () => void } = $props();
  const one = $derived(users.length === 1 ? users[0] : undefined);
  let busy = $state(false);
  let done = $state(0);
  let problem = $state<Problem>();
  // Closed by a navigation, it starts no more deletes.
  const ctl = new AbortController();
  $effect(() => () => ctl.abort());

  async function go() {
    [busy, done, problem] = [true, 0, undefined];
    // One already deleted counts as done: it's gone either way.
    const out = await trash(USERS, users.map((u) => ({ id: u.id, title: u.name })), (n) => (done = n), ctl.signal, true);
    if (ctl.signal.aborted) return;
    busy = false;
    const no = out.failed[0];
    // The server names the links (409) in its own words; spec D8 frames them.
    if (one && no) problem = { text: /links? to this one/.test(no.reason) ? t("users.delete.linked", { name: one.name, reason: no.reason }) : no.reason };
    else ondone(out);
  }
</script>

{#if one}
  <Confirm title={t("users.delete.title", { name: one.name })} action={t("users.delete.button", { name: one.name })} danger {busy} {problem} onconfirm={go} {oncancel}>
    <p>{t("users.delete.lead")}</p>
    <ul>
      <li>{t("users.delete.ends")}</li>
      <li>{t("users.delete.freed", { email: one.email })}</li>
      <li>{t("users.delete.kept")}</li>
    </ul>
  </Confirm>
{:else}
  <Confirm
    title={t("users.bulk.delete.title", { count: users.length })}
    action={busy ? running("delete", done, users.length) : t("users.bulk.delete")}
    danger
    {busy}
    onconfirm={go}
    {oncancel}
  >
    <p>{t("users.bulk.delete.body")}</p>
  </Confirm>
{/if}
