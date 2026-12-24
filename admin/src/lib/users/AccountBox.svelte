<script lang="ts" module>
  // Loaded lazily with this box, so the list and sign-in don't carry its text.
  import text from "#lib/i18n/account.json";
  import { addText } from "#lib/i18n/t.ts";

  addText(text);
</script>

<script lang="ts">
  // The Account box (U5): the account keys, which live outside the profile, and the one Save.
  // Account mode (D14) only: your own Profile. Step 8 adds the props others' boxes need
  // (mode, whose name, Delete) with their use.
  import { t } from "#lib/i18n/t.ts";
  import { session, type Problem } from "#lib/session.svelte.ts";
  import Banner from "#lib/ui/Banner.svelte";
  import LiveRegion from "#lib/ui/LiveRegion.svelte";
  import Password from "#lib/ui/Password.svelte";
  import { adminCount, type Role } from "./roles.ts";
  import { accountBody, type AccountChanges, type Loaded } from "./users.ts";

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
  const asked = $derived(emailChanged && session.access?.users !== true);
  // The session's role, which follows a role change (D19); what was loaded doesn't.
  const mine = $derived(session.me?.role ?? loaded?.role ?? "");
  const role = $derived(roles.find((r) => r.slug === mine)?.name ?? mine);
  // Without the roles list the Admin count is unknown, so neither Admin sentence can be said.
  const admins = $derived(adminCount(roles));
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
  {#if readOnly}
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
      {#if emailChanged}<p id="{id}-note" class="hint">{t("account.emailNote")}</p>{/if}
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
  <p class="role">{t("account.role", { role })}</p>
  {#if roleLine}<p class="hint">{roleLine}</p>{/if}
  {#if !readOnly}
    <div class="foot">
      <button class="primary" type="submit" {disabled}>{saving ? t("edit.saving") : t("edit.save")}</button>
    </div>
  {/if}
  <LiveRegion text={status} />
  <!-- Under the button, so a message appearing can't move it from under the pointer. -->
  {#if problem}<Banner text={problem.text} requestId={problem.requestId} />{/if}
</div>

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
  input {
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
