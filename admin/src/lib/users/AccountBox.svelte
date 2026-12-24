<script lang="ts" module>
  // Loaded lazily with this box, so the list and sign-in don't carry its text.
  import text from "#lib/i18n/account.json";
  import { addText } from "#lib/i18n/t.ts";

  addText(text);
</script>

<script lang="ts">
  // The Account box (U5): the account keys, which live outside the profile, and the one Save.
  // `self` is your own Profile (D14); otherwise someone else's account (D5), within what you
  // may give and reach (D9).
  import { t } from "#lib/i18n/t.ts";
  import { session, type Problem } from "#lib/session.svelte.ts";
  import Banner from "#lib/ui/Banner.svelte";
  import LiveRegion from "#lib/ui/LiveRegion.svelte";
  import Password from "#lib/ui/Password.svelte";
  import Confirm from "./Confirm.svelte";
  import { adminCount, grantable, inReach, type Me, type Role, roleWords, rolesText } from "./roles.ts";
  import { accountBody, type AccountChanges, type Loaded, saveLabel } from "./users.ts";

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
  } = $props();
  const set = (key: keyof AccountChanges, v: string) => {
    const next = { ...changes, [key]: v };
    // The current password goes with its field: an email changed back needs none.
    if (!accountBody(loaded, next).email) delete next.currentPassword;
    changes = next;
    onedit(key);
  };

  const id = $props.id();
  const emailChanged = $derived(!!accountBody(loaded, changes).email);
  // A users holder isn't asked: the server doesn't check it, so the field would take anything.
  const asked = $derived(self && emailChanged && session.access?.users !== true);
  // Yours: the session's role, which follows a role change (D19); what was loaded doesn't.
  const mine = $derived((self ? session.me?.role : loaded?.role) ?? loaded?.role ?? "");
  const role = $derived(roles.find((r) => r.slug === mine)?.name ?? mine);
  // Without the roles list the Admin count is unknown, so neither Admin sentence can be said.
  const admins = $derived(adminCount(roles));
  // Without your abilities the server is left to judge, as the users list does.
  const me = $derived<Me | undefined>(session.me?.abilities && { role: session.me.role, abilities: session.me.abilities });
  // D9: an account you can't reach shows as text; its profile still follows its access.
  const outOfReach = $derived(!self && !!me && !inReach(me, roles.find((r) => r.slug === loaded?.role)));
  const fixed = $derived(readOnly || outOfReach);
  // R2 keeps your own role off these screens, and the last Admin keeps theirs (guard_last_admin).
  const onlyAdmin = $derived(loaded?.role === "admin" && admins === 1);
  const picked = $derived(changes.role ?? loaded?.role ?? "");
  const roleChanged = $derived(!!accountBody(loaded, changes).role);
  const pickedRole = $derived(roles.find((r) => r.slug === picked));
  // roleWords' text is roles.json's, loaded with it (C12).
  let words = $state(false);
  // svelte-ignore state_referenced_locally (a box keeps its mode)
  if (!self) rolesText().then(() => (words = true), () => {});
  const roleErrors = $derived(errors.get("role") ?? []);
  // D5: Save names the costliest change; D7's password adds its own words here.
  const label = $derived(saveLabel(loaded, changes) === "saveAndChangeRole" ? t("account.user.saveAndChangeRole") : t("edit.save"));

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
  const roleLine = $derived(
    mine !== "admin" ? t("account.profile.adminOnly") : admins === undefined ? "" : admins === 1 ? t("account.profile.onlyAdmin") : t("account.profile.otherAdmin"),
  );
  const emailErrors = $derived(errors.get("email") ?? []);
  const currentErrors = $derived(errors.get("currentPassword") ?? []);
  const ids = (...list: (string | false)[]) => list.filter(Boolean).join(" ") || undefined;
</script>

<!-- A group, not a labelled section, as the publish box: axe on a region here crashed Firefox. -->
<div class="box publish" role="group" aria-labelledby="{id}-heading">
  <h2 id="{id}-heading">{t("account.box.heading")}</h2>
  {#if fixed}
    <p>{t("account.emailIs", { email: loaded?.email ?? "" })}</p>
  {:else}
    <div class="field" data-path="email">
      <label for="{id}-email">{t("account.email")}</label>
      <input
        id="{id}-email"
        type="email"
        autocomplete="email"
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
  {#if self || fixed || !roles.some((r) => r.slug === loaded?.role)}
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
      {#if roleChanged}<p id="{id}-role-note" class="hint">{t("account.user.roleNote", { name })}</p>{/if}
      {#if onlyAdmin}<p id="{id}-only" class="hint">{t("account.user.onlyAdmin", { name })}</p>{/if}
      {#if roleErrors.length}<div id="{id}-role-err">{#each roleErrors as m (m)}<p class="field-error">{m}</p>{/each}</div>{/if}
    </div>
  {/if}
  {#if !readOnly}
    <div class="foot">
      <button class="primary" type="submit" {disabled}>{saving ? t("edit.saving") : label}</button>
    </div>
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
  .role {
    margin: 0;
    font-weight: 600;
  }
  .hint {
    margin: 0.25rem 0 0;
  }
  .foot {
    display: flex;
    justify-content: flex-end;
    margin: 0.75rem -1rem 0;
    padding: 0.75rem 1rem 0;
    border-top: 1px solid var(--c-line);
  }
  .box :global(.banner) {
    margin: 0.75rem 0 0;
  }
</style>
