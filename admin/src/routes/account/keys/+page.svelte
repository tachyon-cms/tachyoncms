<script lang="ts">
  // Your account › API keys (D16): your keys, and adding, rotating (D18) and revoking one.
  import { tick } from "svelte";
  import { beforeNavigate } from "$app/navigation";
  import { ApiError } from "#lib/api/errors.ts";
  import { ago } from "#lib/i18n/ago.ts";
  import { LOCALE, t } from "#lib/i18n/t.ts";
  import { errorText, heldRequest, session, type Problem } from "#lib/session.svelte.ts";
  import Banner from "#lib/ui/Banner.svelte";
  import Skeleton from "#lib/ui/Skeleton.svelte";
  import Table from "#lib/ui/Table.svelte";
  import Confirm from "#lib/users/Confirm.svelte";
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
  // Two keys with one name are told apart by how they start, which the server keeps unique.
  const named = (k: KeyInfo) => ((rows ?? []).filter((x) => x.name === k.name).length > 1 ? t("account.keys.named", { name: k.name, prefix: `tcy_${k.prefix}_…` }) : k.name);

  let adding = $state(false);
  let sending = $state(false);
  let errors = $state(new Map<string, string[]>());
  // The page's one live region.
  let said = $state("");

  // A new key's secret, only while its dialog is open (D17): emptied when it closes, kept nowhere else.
  let secret = $state("");
  // A create or rotate whose answer never came (D20 Network): it may have happened, so the list
  // reloads and says so; nothing is sent again by itself.
  let lost = $state<Problem>();
  // A rotate of a key revoked elsewhere (D18).
  let gone = $state(false);
  // Said once the secret dialog closes: until then the page behind it is inert.
  let shownSaid = "";
  // The rotated key's new id, whose Rotate gets the focus back then; an added key's goes to Add key.
  let shownFor = "";
  // Each add's and rotate's own: leaving the page aborts one held for re-sign-in, so it's never
  // sent after you've gone, where its secret would have nowhere to show.
  let ctl: AbortController | undefined;
  $effect(() => () => ctl?.abort());

  let opener = $state<HTMLButtonElement>();
  function open() {
    errors = new Map();
    lost = undefined;
    gone = false;
    adding = true;
  }
  /** Focus goes back to Add key, which a click doesn't focus in Safari (D22). */
  async function close() {
    adding = false;
    await tick();
    opener?.focus();
  }

  /** Emptied first, so the same sentence twice in a row is read out twice. */
  async function announce(text: string) {
    said = "";
    await tick();
    said = text;
  }

  async function done() {
    secret = "";
    await tick();
    ((shownFor && document.querySelector<HTMLElement>(`[data-rotate="${CSS.escape(shownFor)}"]`)) || opener)?.focus();
    await announce(shownSaid);
  }

  /** No answer, a gateway's instead of ours, or a 2xx that can't be read: what was asked may
   * have happened without its secret shown. */
  const mayHave = (e: unknown) => e instanceof ApiError && (e.status === 0 || e.status >= 500 || (e.status >= 200 && e.status < 300));

  beforeNavigate((nav) => {
    // While a create or rotate is out too: leaving would lose its answer, and with it the secret. Not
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
      shownSaid = t("account.keys.added", { name: made.name ?? "" });
      shownFor = "";
      secret = made.key;
      load();
    } catch (e) {
      // Left the page while it was held: nothing was sent, and there's nowhere to say so.
      if (e instanceof DOMException && e.name === "AbortError") return;
      // No answer, a gateway's instead of ours, or a 2xx that can't be read: the key may exist
      // without its secret shown. A held 401 whose re-sign-in check got no answer also lands
      // here (`held` throws a network error), though the server refused that create: accepted,
      // as "may" stays true and the reloaded list shows no new key.
      if (mayHave(e)) {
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

  // The open rotate or revoke confirm (D18), and the row button that opened it.
  let asking = $state<{ key: KeyInfo; rotate: boolean }>();
  let revoking = $state(false);
  let refusal = $state<Problem>();
  let rowButton = $state<HTMLElement>();
  function ask(k: KeyInfo, rotate: boolean, e: MouseEvent) {
    refusal = undefined;
    lost = undefined;
    gone = false;
    rowButton = e.currentTarget as HTMLElement;
    asking = { key: k, rotate };
  }
  let heading = $state<HTMLElement>();
  /** The confirm closes; a button that's gone with its row leaves the focus to `fallback`. */
  async function settle(fallback?: HTMLElement) {
    asking = undefined;
    await tick();
    if (!rowButton?.isConnected) (fallback ?? opener)?.focus();
  }

  async function confirmed() {
    if (!asking || sending || revoking) return;
    const k = asking.key;
    const name = named(k);
    refusal = undefined;
    // A row that's gone gives the focus to the next row's Revoke. By id: a reload since may hold fresh objects.
    const at = rows?.findIndex((x) => x.id === k.id) ?? -1;
    const after = at < 0 ? undefined : rows?.[at + 1];
    const drop = async () => {
      rows = rows?.filter((x) => x.id !== k.id);
      load();
      // D22: the next row's Revoke, else the section's heading.
      await settle((after && document.querySelector<HTMLElement>(`[data-revoke="${CSS.escape(after.id)}"]`)) || heading);
    };
    if (!asking.rotate) {
      revoking = true;
      try {
        await heldRequest("DELETE", `/api/auth/keys/${encodeURIComponent(k.id)}`);
      } catch (e) {
        // Already gone is what was asked.
        if (!(e instanceof ApiError && e.status === 404)) return void (refusal = errorText(e));
      } finally {
        revoking = false;
      }
      await drop();
      await announce(t("account.keys.revoked", { name }));
      return;
    }
    sending = true;
    try {
      // Like an add: the answer holds the new secret, shown once by the secret dialog. The old
      // key stopped the moment the server answered.
      ctl = new AbortController();
      const made = await heldRequest<Partial<KeyInfo & { key: string }>>("POST", `/api/auth/keys/${encodeURIComponent(k.id)}/rotate`, { signal: ctl.signal });
      if (!made?.key || !made.id) throw new ApiError({ status: 201, title: t("errors.badAnswer") });
      const { key: fresh, ...info } = made;
      // Closed before the secret opens, so the confirm's focus return can't land behind it.
      await settle();
      said = "";
      shownSaid = t("account.keys.rotated", { name });
      shownFor = made.id;
      secret = fresh;
      rows = rows?.map((x) => (x.id === k.id ? ({ ...x, ...info } as KeyInfo) : x));
      load();
    } catch (e) {
      if (e instanceof DOMException && e.name === "AbortError") return;
      if (e instanceof ApiError && e.status === 404) {
        gone = true;
        await drop();
        // The banner arrives already filled, which a screen reader may not read out.
        await announce(t("account.keys.gone"));
      } else if (mayHave(e)) {
        const p = errorText(e);
        lost = { ...p, text: `${p.text} ${t("account.keys.rotateLost")}` };
        load();
        await settle();
      } else refusal = errorText(e);
    } finally {
      sending = false;
    }
  }
</script>

<h2 id="{id}-heading" tabindex="-1" bind:this={heading}>{t("account.tab.keys")}</h2>
<p>{t("account.keys.intro")}</p>
<p><button type="button" class="primary" bind:this={opener} disabled={!rows && !listProblem} onclick={open}>{t("account.keys.add")}</button></p>
{#if lost}<Banner text={lost.text} requestId={lost.requestId} />{/if}
<!-- Said by the page's live region, so not read out twice. -->
{#if gone}<Banner tone="info" live={false} text={t("account.keys.gone")} />{/if}
{#if listProblem}<Banner text={listProblem.text} requestId={listProblem.requestId} />{/if}
{#if !rows}
  {#if !listProblem}<Skeleton label={t("account.keys.loading")} />{/if}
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
      { key: "action", label: "" },
    ]}
    {rows}
    key={(k) => k.id}
  >
    {#snippet row(k: KeyInfo)}
      <th scope="row">{k.name}</th>
      <td><code>tcy_{k.prefix}_…</code></td>
      <td>{scopeWords(k.scopes, session.schemas)}</td>
      <td>
        {#if expired(k)}{t("account.keys.expired")}{:else if k.expiresAt}<time datetime={k.expiresAt}>{day.format(new Date(k.expiresAt))}</time>{:else}{t(
            "account.keys.never",
          )}{/if}
      </td>
      <td>{#if k.lastUsedAt}<time datetime={k.lastUsedAt}>{ago(k.lastUsedAt)}</time>{:else}{t("account.keys.neverUsed")}{/if}</td>
      <td>
        <div class="row-actions">
          <!-- An expired key has stopped already: a new secret for it would be expired too. -->
          {#if !expired(k)}<button type="button" data-rotate={k.id} onclick={(e) => ask(k, true, e)}>{t("account.keys.rotate")} <span class="vh">{named(k)}</span></button>{/if}
          <button type="button" data-revoke={k.id} onclick={(e) => ask(k, false, e)}>{t("account.keys.revoke")} <span class="vh">{named(k)}</span></button>
        </div>
      </td>
    {/snippet}
  </Table>
{/if}
<!-- Always mounted, so what happened is read out. -->
<p role="status" class="vh">{said}</p>

{#if adding}
  <KeyForm busy={sending} {errors} onsubmit={add} oncancel={close} />
{/if}
{#if asking}
  {@const rotate = asking.rotate}
  <Confirm
    title={rotate ? t("account.keys.rotateTitle", { name: named(asking.key) }) : t("account.keys.revokeTitle", { name: named(asking.key) })}
    action={rotate ? t("account.keys.rotateKey") : t("account.keys.revokeKey")}
    busy={sending || revoking}
    problem={refusal}
    danger
    opener={rowButton}
    onconfirm={confirmed}
    oncancel={() => settle()}
  >
    <p>{rotate ? t("account.keys.rotateBody") : t("account.keys.revokeBody")}</p>
  </Confirm>
{/if}
{#if secret}
  <SecretDialog
    {secret}
    onclose={done}
  />
{/if}
