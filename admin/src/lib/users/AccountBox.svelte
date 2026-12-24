<script lang="ts" module>
  // Loaded lazily with this box, so the list and sign-in don't carry its text.
  import text from "#lib/i18n/account.json";
  import { addText } from "#lib/i18n/t.ts";

  addText(text);
</script>

<script lang="ts">
  // The Account box (U5): the account keys, which live outside the profile, and the one Save.
  // `self` is your own Profile (D14); otherwise someone else's account (D5), within what you
  // may give and reach (D9). With nothing `loaded`, a new account (D6).
  import { tick, untrack } from "svelte";
  import { t } from "#lib/i18n/t.ts";
  import { rolesHref } from "#lib/nav.ts";
  import { errorText, session, type Problem } from "#lib/session.svelte.ts";
  import Banner from "#lib/ui/Banner.svelte";
  import LiveRegion from "#lib/ui/LiveRegion.svelte";
  import Password from "#lib/ui/Password.svelte";
  import { selectAll } from "#lib/ui/selectAll.ts";
  import Confirm from "./Confirm.svelte";
  import DeleteUser from "./DeleteUser.svelte";
  import { checkPassword, generatePassword, problemText } from "./password.ts";
  import { adminCount, grantable, inReach, type Me, type Role, roleWords, rolesText } from "./roles.ts";
  import { accountBody, type AccountChanges, type Loaded, saveLabel, usersText } from "./users.ts";

  let {
    loaded,
    roles,
    readOnly,
    saving,
    disabled,
    status,
    errors,
    problem,
    changes = $bindable(),
    onedit,
    self,
    name,
    deletable,
  }: {
    loaded: Loaded | null;
    roles: Role[];
    readOnly: boolean;
    saving: boolean;
    /** Whether saving is blocked: nothing changed, or a save is on its way. */
    disabled: boolean;
    /** What the last save said, announced. */
    status: string;
    errors: Map<string, string[]>;
    problem?: Problem;
    changes: AccountChanges;
    /** A box value was edited: what was said of it goes, as a form field's does. */
    onedit: (key: keyof AccountChanges) => void;
    /** Your own account; else someone else's. */
    self: boolean;
    /** Whose account: their title, in the sentences about them. */
    name: string;
    /** Given when they may be deleted (D8): whose user id, and who's told once it's gone. */
    deletable?: { id: string; ondeleted: () => void };
  } = $props();
  const set = (key: keyof AccountChanges, v: string) => {
    const next = { ...changes, [key]: v };
    // The current password goes with its field: an email changed back needs none.
    if (!accountBody(loaded, next).email) delete next.currentPassword;
    // What Copy said was of the password before.
    if (key === "password") [said, refused] = ["", false];
    changes = next;
    onedit(key);
  };

  const id = $props.id();
  // D6: a new account starts as a Viewer, the server's default and the least it can give, with
  // a temporary password made here. It lives only in `changes`, which the screen empties once
  // it's sent and drops when you leave: never a URL, page state, storage or a log.
  // svelte-ignore state_referenced_locally (a box keeps its mode)
  if (!loaded && !self && changes.password === undefined) changes = { role: "viewer", ...changes, password: generatePassword() };
  const emailChanged = $derived(!!loaded && !!accountBody(loaded, changes).email);
  // A users holder isn't asked: the server doesn't check it, so the field would take anything.
  const asked = $derived(self && emailChanged && session.access?.users !== true);
  // Yours: the session's role, which follows a role change (D19); what was loaded doesn't.
  const mine = $derived((self ? session.me?.role : loaded?.role) ?? loaded?.role ?? changes.role ?? "");
  const role = $derived(roles.find((r) => r.slug === mine)?.name ?? mine);
  // Without the roles list the Admin count is unknown, so neither Admin sentence can be said.
  const admins = $derived(adminCount(roles));
  // Without your abilities the server is left to judge, as the users list does.
  const me = $derived<Me | undefined>(session.me?.abilities && { role: session.me.role, abilities: session.me.abilities });
  // D9: an account you can't reach shows as text; its profile still follows its access.
  const outOfReach = $derived(!self && !!me && !!loaded && !inReach(me, roles.find((r) => r.slug === loaded.role)));
  const fixed = $derived(readOnly || outOfReach);
  // Out of reach after an access reload (D19), say: what was changed here can't be sent, and
  // a hidden field mustn't be, so it goes, and Save's label with it.
  $effect(() => {
    if (fixed && loaded && Object.keys(changes).length) untrack(() => (changes = {}));
  });
  // R2 keeps your own role off these screens, and the last Admin keeps theirs (guard_last_admin).
  const onlyAdmin = $derived(loaded?.role === "admin" && admins === 1);
  const picked = $derived(changes.role ?? loaded?.role ?? "");
  const roleChanged = $derived(!!loaded && !!accountBody(loaded, changes).role);
  const pickedRole = $derived(roles.find((r) => r.slug === picked));
  // roleWords' text is roles.json's, loaded with it (C12).
  let words = $state(false);
  // Also the delete dialog's words, so Delete user waits for them.
  let checks = $state(false);
  // Why they didn't load: said, with Try again, where Delete user would be.
  let textFailed = $state<Problem>();
  // svelte-ignore state_referenced_locally (a box keeps its mode)
  if (!self) {
    rolesText().then(() => (words = true), () => {});
    loadText();
  }
  /** The password checks' words (C11). Until they're in, or if they can't load, the server
   * checks alone: a save is never stopped by a message that can't be read. */
  function loadText() {
    textFailed = undefined;
    usersText().then(
      () => (checks = true),
      (e: unknown) => (textFailed = errorText(e)),
    );
  }
  const roleErrors = $derived(errors.get("role") ?? []);
  // D5: Save names the costliest change; a new account is created.
  const label = $derived(!loaded ? t("account.user.create") : { save: t("edit.save"), saveAndSetPassword: t("account.user.saveAndSetPassword"), saveAndChangeRole: t("account.user.saveAndChangeRole") }[saveLabel(loaded, changes)]);

  // D6 and D7: someone else's temporary password, offered on a new account and on request.
  const offered = $derived(!self && !fixed);
  const passwordErrors = $derived(errors.get("password") ?? []);
  let passwordInput = $state<HTMLInputElement>();
  let setButton = $state<HTMLButtonElement>();
  /** What the client check says of the password (D6), against the email it's saved with: a new
   * one, when that changes in the same save, as the server checks it. */
  export function problems(): { path: string; message: string }[] {
    if (!checks || changes.password === undefined) return [];
    const found = checkPassword(changes.password, changes.email ?? loaded?.email ?? "");
    return found ? [{ path: "password", message: problemText(found) }] : [];
  }
  async function reveal() {
    set("password", generatePassword());
    await tick();
    passwordInput?.focus();
  }
  async function keep() {
    const rest = { ...changes };
    delete rest.password;
    changes = rest;
    onedit("password");
    await tick();
    setButton?.focus();
  }
  /** Make another: said in the live region, never the password itself. */
  async function another() {
    set("password", generatePassword());
    await tick();
    said = t("account.user.anotherMade");
  }
  // As a new key's Copy (D17): the result said once, in words, inside the box.
  let said = $state("");
  let refused = $state(false);
  async function copy() {
    said = "";
    refused = false;
    try {
      await navigator.clipboard.writeText(changes.password ?? "");
      await tick();
      said = t("account.keys.secret.copied");
    } catch {
      // No permission, or the page wasn't focused: the password, focused, is all selected.
      refused = true;
      await tick();
      passwordInput?.focus();
    }
  }

  let ask = $state<{ opener?: HTMLElement; answer: (ok: boolean) => void }>();
  /** Saving may go on: true unless it moves someone off Admin and you cancel (D5). */
  export function confirmed(opener?: HTMLElement): Promise<boolean> {
    if (self || loaded?.role !== "admin" || !roleChanged) return Promise.resolve(true);
    return new Promise((answer) => (ask = { opener, answer }));
  }
  const reply = (ok: boolean) => {
    ask?.answer(ok);
    ask = undefined;
  };
  // Gone with the dialog open: the save that asked is cancelled, not left waiting.
  $effect(() => () => ask?.answer(false));
  const roleLine = $derived(
    mine !== "admin" ? t("account.profile.adminOnly") : admins === undefined ? "" : admins === 1 ? t("account.profile.onlyAdmin") : t("account.profile.otherAdmin"),
  );
  const emailErrors = $derived(errors.get("email") ?? []);
  const currentErrors = $derived(errors.get("currentPassword") ?? []);
  // D8 and D9: not yours (R2), not out of reach, and never the last Admin (guard_last_admin).
  // An Admin with no count to go by might be the last one: the server would refuse.
  const deletes = $derived(!!deletable && !!loaded && !self && !outOfReach && !onlyAdmin && !(loaded.role === "admin" && admins === undefined));
  const mayDelete = $derived(deletes && checks);
  let deleting = $state<{ opener: HTMLElement }>();
  const ids = (...list: (string | false)[]) => list.filter(Boolean).join(" ") || undefined;
  // Save is disabled while it saves and until the next change, and a disabled button drops focus
  // to the page: once saved, the box's heading takes it, as the publish box's status line does.
  let heading: HTMLElement;
  let wasSaving = false;
  $effect(() => {
    if (wasSaving && !saving && (!document.activeElement || document.activeElement === document.body)) heading.focus();
    wasSaving = saving;
  });
</script>

<!-- A group, not a labelled section, as the publish box: axe on a region here crashed Firefox. -->
<div class="box publish" role="group" aria-labelledby="{id}-heading">
  <h2 id="{id}-heading" tabindex="-1" bind:this={heading}>{t("account.box.heading")}</h2>
  {#if fixed}
    <p>{t("account.emailIs", { email: loaded?.email ?? "" })}</p>
  {:else}
    <div class="field" data-path="email">
      <label for="{id}-email">{t("account.email")}{#if !loaded}&nbsp;<span class="required">{t("fields.required")}</span>{/if}</label>
      <input
        id="{id}-email"
        type="email"
        autocomplete="email"
        required={!loaded}
        spellcheck="false"
        aria-invalid={emailErrors.length ? "true" : undefined}
        aria-describedby={ids(emailChanged && `${id}-note`, emailErrors.length > 0 && `${id}-email-err`)}
        bind:value={() => changes.email ?? loaded?.email ?? "", (v) => set("email", v)}
      />
      {#if emailChanged}<p id="{id}-note" class="hint">{self ? t("account.emailNote") : t("account.user.emailNote", { name })}</p>{/if}
      {#if emailErrors.length}<div id="{id}-email-err">{#each emailErrors as m (m)}<p class="field-error">{m}</p>{/each}</div>{/if}
    </div>
    {#if asked}
      <div class="field" data-path="currentPassword">
        <label for="{id}-current">{t("account.currentPassword")}&nbsp;<span class="required">{t("fields.required")}</span></label>
        <Password
          id="{id}-current"
          autocomplete="current-password"
          required
          aria-invalid={currentErrors.length ? "true" : undefined}
          aria-describedby={ids(currentErrors.length > 0 && `${id}-current-err`)}
          bind:value={() => changes.currentPassword ?? "", (v) => set("currentPassword", v)}
        />
        {#if currentErrors.length}<div id="{id}-current-err">{#each currentErrors as m (m)}<p class="field-error">{m}</p>{/each}</div>{/if}
      </div>
    {/if}
  {/if}
  {#if self || fixed || !roles.some((r) => r.slug === picked)}
    <!-- A roles list that's missing, or doesn't know their role, can't offer a choice: the role is text. -->
    <p class="role">{t("account.role", { role })}</p>
    {#if self && roleLine}<p class="hint">{roleLine}</p>{/if}
    {#if outOfReach}<p class="hint">{t("account.user.outOfReach")}</p>{/if}
  {:else}
    <div class="field" data-path="role">
      <label for="{id}-role">{t("account.user.role")}</label>
      <select
        id="{id}-role"
        disabled={onlyAdmin}
        aria-invalid={roleErrors.length ? "true" : undefined}
        aria-describedby={ids(
          words && !!pickedRole && `${id}-words`,
          roleChanged && `${id}-role-note`,
          onlyAdmin && `${id}-only`,
          roleErrors.length > 0 && `${id}-role-err`,
        )}
        bind:value={() => picked, (v) => set("role", v)}
      >
        {#each roles as r (r.slug)}
          {@const refused = !!me && !grantable(me, r)}
          <option value={r.slug} disabled={refused}>{refused ? t("account.user.roleOption", { role: r.name, reason: t("account.user.cantGive") }) : r.name}</option>
        {/each}
      </select>
      {#if words && pickedRole}<p id="{id}-words" class="hint">{roleWords(pickedRole)}</p>{/if}
      <p class="hint"><a href={rolesHref()}>{t("account.user.eachRole")}</a></p>
      {#if roleChanged}<p id="{id}-role-note" class="hint">{t("account.user.roleNote", { name })}</p>{/if}
      {#if onlyAdmin}<p id="{id}-only" class="hint">{t("account.user.onlyAdmin", { name })}</p>{/if}
      {#if roleErrors.length}<div id="{id}-role-err">{#each roleErrors as m (m)}<p class="field-error">{m}</p>{/each}</div>{/if}
    </div>
  {/if}
  {#if offered && changes.password !== undefined}
    <div class="field" data-path="password">
      <label for="{id}-password">{t("account.user.password")}</label>
      <!-- T1: plain text with autocomplete off, so the browser neither offers the Admin's own
           password here nor saves this one as theirs. Shown on purpose: it's read off this
           screen and sent by hand. -->
      <input
        id="{id}-password"
        class="key"
        type="text"
        autocomplete="off"
        spellcheck="false"
        bind:this={passwordInput}
        {@attach selectAll}
        aria-invalid={passwordErrors.length ? "true" : undefined}
        aria-describedby={ids(`${id}-password-note`, refused && `${id}-refused`, passwordErrors.length > 0 && `${id}-password-err`)}
        bind:value={() => changes.password ?? "", (v) => set("password", v)}
      />
      <p id="{id}-password-note" class="hint">{loaded ? t("account.user.passwordNote", { name }) : t("account.user.invite")}</p>
      {#if refused}<p id="{id}-refused" class="field-error">{t("account.copyFailed")}</p>{/if}
      {#if passwordErrors.length}<div id="{id}-password-err">{#each passwordErrors as m (m)}<p class="field-error">{m}</p>{/each}</div>{/if}
      <div class="buttons">
        <button type="button" onclick={copy}>{t("account.keys.secret.copy")}</button>
        <button type="button" onclick={another}>{t("account.user.another")}</button>
        {#if loaded}<button type="button" onclick={keep}>{t("account.user.keepPassword")}</button>{/if}
      </div>
      <LiveRegion text={said} />
    </div>
  {:else if offered && loaded}
    <div class="field">
      <button type="button" bind:this={setButton} onclick={reveal}>{t("account.user.setPassword")}</button>
    </div>
  {/if}
  {#if !readOnly || mayDelete}
    <div class="foot">
      {#if mayDelete}
        <button class="delete" type="button" disabled={saving} onclick={(e) => (deleting = { opener: e.currentTarget })}>{t("account.user.delete")}</button>
      {/if}
      {#if !readOnly}<button class="primary" type="submit" {disabled}>{saving ? t("edit.saving") : label}</button>{/if}
    </div>
  {/if}
  {#if deletes && textFailed}
    <Banner text={textFailed.text} requestId={textFailed.requestId}>
      <button type="button" onclick={loadText}>{t("errors.retry")}</button>
    </Banner>
  {/if}
  <LiveRegion text={status} />
  <!-- Under the button, so a message appearing can't move it from under the pointer. -->
  {#if problem}<Banner text={problem.text} requestId={problem.requestId} />{/if}
</div>
{#if ask}
  <Confirm title={t("account.user.takeAdmin", { name })} action={t("account.user.changeRole")} busy={false} opener={ask.opener} onconfirm={() => reply(true)} oncancel={() => reply(false)}>
    <p>{t("account.user.takeAdminBody")}</p>
  </Confirm>
{/if}

{#if deleting && deletable && loaded}
  <DeleteUser
    users={[{ id: deletable.id, name, email: loaded.email }]}
    opener={deleting.opener}
    ondone={deletable.ondeleted}
    oncancel={() => (deleting = undefined)}
  />
{/if}

<style>
  .box {
    margin: 0 0 1rem;
    padding: 0.75rem 1rem;
    border: 1px solid var(--c-line);
    border-radius: 8px;
    background: var(--c-surface);
  }
  h2 {
    margin: 0 0 0.75rem;
    font-size: 1rem;
  }
  .field {
    margin: 0 0 1rem;
  }
  label {
    display: block;
    margin: 0 0 0.25rem;
    font-weight: 600;
  }
  .required {
    font-weight: 400;
    color: var(--c-muted);
  }
  input,
  select {
    width: 100%;
    box-sizing: border-box;
  }
  .buttons {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem;
    margin: 0.5rem 0 0;
  }
  .role {
    margin: 0;
    font-weight: 600;
  }
  .hint {
    margin: 0.25rem 0 0;
  }
  .foot {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 0.75rem;
    margin: 0.75rem -1rem 0;
    padding: 0.75rem 1rem 0;
    border-top: 1px solid var(--c-line);
  }
  .foot .primary {
    margin-left: auto;
  }
  /* A destructive action reads as a red link, as Move to Trash does (D21). */
  .delete {
    padding: 0;
    min-height: 1.5rem;
    border: 0;
    background: none;
    color: var(--c-danger);
    text-decoration: underline;
  }
  .box :global(.banner) {
    margin: 0.75rem 0 0;
  }
</style>
