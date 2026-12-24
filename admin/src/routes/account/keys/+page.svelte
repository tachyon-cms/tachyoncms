<script lang="ts">
  // Your account › API keys (D16): your keys, and adding one.
  import { tick } from "svelte";
  import { beforeNavigate } from "$app/navigation";
  import { ApiError } from "#lib/api/errors.ts";
  import { ago } from "#lib/i18n/ago.ts";
  import { LOCALE, t } from "#lib/i18n/t.ts";
  import { errorText, heldRequest, session, type Problem } from "#lib/session.svelte.ts";
  import Banner from "#lib/ui/Banner.svelte";
  import Table from "#lib/ui/Table.svelte";
  import KeyForm from "#lib/users/KeyForm.svelte";
  import SecretDialog from "#lib/users/SecretDialog.svelte";
  import { scopeWords } from "#lib/users/scopes.ts";
  import { listKeys, type KeyInfo } from "#lib/users/sessions.ts";

  const id = $props.id();
  // A caller refused keys (one signed in through a key) gets the server's sentence in the banner (D13).
  let rows = $state<KeyInfo[]>();
  let listProblem = $state<Problem>();
  // Only the latest load writes, so an earlier answer arriving late can't put back an old list.
  let loads = 0;
  function load() {
    const n = ++loads;
    listKeys().then(
      (k) => {
        if (n !== loads) return;
        rows = k;
        listProblem = undefined;
      },
      (e) => n === loads && (listProblem = errorText(e)),
    );
  }
  load();

  const day = new Intl.DateTimeFormat(LOCALE, { day: "numeric", month: "short", year: "numeric" });
  const expired = (k: KeyInfo) => !!k.expiresAt && Date.parse(k.expiresAt) <= Date.now();

  let adding = $state(false);
  let sending = $state(false);
  let errors = $state(new Map<string, string[]>());
  // The page's one live region.
  let said = $state("");

  // A new key's secret, only while its dialog is open (D17): emptied when it closes, kept nowhere else.
  let secret = $state("");
  // A create whose answer never came (D20 Network): it may have happened, so the list reloads
  // and says so; nothing is sent again by itself.
  let lost = $state<Problem>();
  // Said once the secret dialog closes: until then the page behind it is inert.
  let added = "";
  // Each add's own: leaving the page aborts a create held for re-sign-in, so it's never sent
  // after you've gone, where its secret would have nowhere to show.
  let ctl: AbortController | undefined;
  $effect(() => () => ctl?.abort());

  let opener = $state<HTMLButtonElement>();
  function open() {
    errors = new Map();
    lost = undefined;
    adding = true;
  }
  /** Focus goes back to Add key, which a click doesn't focus in Safari (D22). */
  async function close() {
    adding = false;
    await tick();
    opener?.focus();
  }

  async function done() {
    secret = "";
    await close();
    said = t("account.keys.added", { name: added });
  }

  beforeNavigate((nav) => {
    // While a create is out too: leaving would lose its answer, and with it the secret. Not
    // while it's held for re-sign-in: the server refused it, and leaving aborts it unsent.
    if (!secret && !(sending && !session.expired)) return;
    // Closing or reloading the tab: the browser asks, in its own words.
    if (nav.type === "leave") return nav.cancel();
    if (!confirm(t("account.keys.leave"))) nav.cancel();
  });

  async function add(body: { name: string; scopes: string[]; expiresAt?: string }) {
    if (sending) return;
    sending = true;
    errors = new Map();
    try {
      // The answer holds the secret; showing it once is the secret dialog's job. Until then it isn't kept.
      // A 401 is held and sent again only after you sign in again as yourself; the server
      // refused the first, so no key was made.
      ctl = new AbortController();
      const made = await heldRequest<Partial<KeyInfo & { key: string }>>("POST", "/api/auth/keys", { json: body, signal: ctl.signal });
      // A 2xx without the secret: the key was made, but it can't be shown.
      if (!made?.key) throw new ApiError({ status: 201, title: t("errors.badAnswer") });
      adding = false;
      said = "";
      added = made.name ?? "";
      secret = made.key;
      load();
    } catch (e) {
      // Left the page while it was held: nothing was sent, and there's nowhere to say so.
      if (e instanceof DOMException && e.name === "AbortError") return;
      // No answer, a gateway's instead of ours, or a 2xx that can't be read: the key may exist
      // without its secret shown. A held 401 whose re-sign-in check got no answer also lands
      // here (`held` throws a network error), though the server refused that create: accepted,
      // as "may" stays true and the reloaded list shows no new key.
      if (e instanceof ApiError && (e.status === 0 || e.status >= 500 || (e.status >= 200 && e.status < 300))) {
        const p = errorText(e);
        lost = { ...p, text: `${p.text} ${t("account.keys.lost")}` };
        void close();
        load();
        return;
      }
      // A 422 lands on its inputs; a path the form has no input for, or any other refusal, is
      // said above its buttons.
      const found: Record<string, string[]> = {};
      for (const x of e instanceof ApiError && e.status === 422 ? e.errors : []) {
        const at = ["name", "scopes", "expiresAt"].includes(x.path) ? x.path : "";
        (found[at] ??= []).push(at ? x.message : `${x.path}: ${x.message}`);
      }
      errors = new Map(Object.keys(found).length ? Object.entries(found) : [["", [errorText(e).text]]]);
    } finally {
      sending = false;
    }
  }
</script>

<h2 id="{id}-heading">{t("account.tab.keys")}</h2>
<p>{t("account.keys.intro")}</p>
<p><button type="button" class="primary" bind:this={opener} disabled={!rows && !listProblem} onclick={open}>{t("account.keys.add")}</button></p>
{#if lost}<Banner text={lost.text} requestId={lost.requestId} />{/if}
{#if listProblem}<Banner text={listProblem.text} requestId={listProblem.requestId} />{/if}
{#if !rows}
  {#if !listProblem}<p>{t("account.keys.loading")}</p>{/if}
{:else if !rows.length}
  <p>{t("account.keys.empty")}</p>
{:else}
  <Table
    label={t("account.tab.keys")}
    columns={[
      { key: "name", label: t("account.keys.col.name") },
      { key: "prefix", label: t("account.keys.col.prefix") },
      { key: "scopes", label: t("account.keys.col.scopes") },
      { key: "expires", label: t("account.keys.col.expires") },
      { key: "used", label: t("account.keys.col.used") },
    ]}
    {rows}
    key={(k) => k.id}
  >
    {#snippet row(k: KeyInfo)}
      <td>{k.name}</td>
      <td><code>tcy_{k.prefix}_…</code></td>
      <td>{scopeWords(k.scopes, session.schemas)}</td>
      <td>
        {#if expired(k)}{t("account.keys.expired")}{:else if k.expiresAt}<time datetime={k.expiresAt}>{day.format(new Date(k.expiresAt))}</time>{:else}{t(
            "account.keys.never",
          )}{/if}
      </td>
      <td>{#if k.lastUsedAt}<time datetime={k.lastUsedAt}>{ago(k.lastUsedAt)}</time>{:else}{t("account.keys.neverUsed")}{/if}</td>
    {/snippet}
  </Table>
{/if}
<!-- Always mounted, so what happened is read out. -->
<p role="status" class="vh">{said}</p>

{#if adding}
  <KeyForm busy={sending} {errors} onsubmit={add} oncancel={close} />
{/if}
{#if secret}
  <SecretDialog
    {secret}
    onclose={done}
  />
{/if}
