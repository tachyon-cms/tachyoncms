<script lang="ts">
  // D8: the confirm before users are deleted, and the deletes. One user gets their own
  // dialog, which stays open on a refusal to show why; several get the bulk one, and
  // `ondone` hears each refusal for the summary.
  import { beforeNavigate } from "$app/navigation";
  import { t } from "#lib/i18n/t.ts";
  import { inSentence, running, trash, type Outcome } from "#lib/list/bulk.ts";
  import type { Problem } from "#lib/session.svelte.ts";
  import Confirm from "./Confirm.svelte";
  import { USERS } from "./users.ts";

  let {
    users,
    opener,
    ondone,
    oncancel,
  }: {
    /** `email` may be "" when it isn't known: the dialog then says "the address". */
    users: { id: string; name: string; email: string }[];
    /** The button clicked, which gets focus back: Safari doesn't focus one on a click. */
    opener?: HTMLElement;
    ondone: (out: Outcome) => void;
    oncancel: () => void;
  } = $props();
  const one = $derived(users.length === 1 ? users[0] : undefined);
  let busy = $state(false);
  let done = $state(0);
  let problem = $state<Problem>();
  let started = $state(false);
  // Closed by a navigation, it starts no more deletes.
  const ctl = new AbortController();
  $effect(() => () => ctl.abort());
  // No leaving while deletes run: those done would go unreported, and they can't be undone.
  // A close or reload of the tab gets the browser's own question.
  beforeNavigate((nav) => {
    if (busy) nav.cancel();
  });

  async function go() {
    [busy, done, problem, started] = [true, 0, undefined, true];
    // One already deleted counts as done: it's gone either way.
    const out = await trash(USERS, users.map((u) => ({ id: u.id, title: u.name })), (n) => (done = n), ctl.signal, true);
    if (ctl.signal.aborted) return;
    busy = false;
    const no = out.failed[0];
    // A 409 for links (`code: "linked"`) is framed as spec D8 says; any other refusal is the server's own.
    if (one && no) problem = { text: no.code === "linked" ? t("users.delete.linked", { name: one.name, reason: inSentence(no.reason) }) : no.reason, requestId: no.requestId };
    else ondone(out);
  }
</script>

{#if one}
  <Confirm title={t("users.delete.title", { name: one.name })} action={t("users.delete.button", { name: one.name })} danger {busy} {problem} {opener} onconfirm={go} {oncancel}>
    <p>{t("users.delete.lead")}</p>
    <ul>
      <li>{t("users.delete.ends")}</li>
      <li>{one.email ? t("users.delete.freed", { email: one.email }) : t("users.delete.freedAddress")}</li>
      <li>{t("users.delete.kept")}</li>
    </ul>
  </Confirm>
{:else}
  <Confirm
    title={t("users.bulk.delete.title", { count: users.length })}
    action={t("users.bulk.delete")}
    danger
    {busy}
    {opener}
    onconfirm={go}
    {oncancel}
  >
    <p>{t("users.bulk.delete.body")}</p>
    {#if busy}
      <p><progress max={users.length} value={done} aria-label={t("bulk.progress")}></progress> {running("delete", done, users.length)}</p>
    {/if}
    <!-- Said once as the deletes start, not per delete: 100 users would be 100 announcements.
         The list's summary says how they ended. -->
    <p role="status" class="vh">{started ? t("users.bulk.delete.started", { count: users.length }) : ""}</p>
  </Confirm>
{/if}
