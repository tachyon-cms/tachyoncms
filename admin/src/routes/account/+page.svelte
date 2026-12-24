<script lang="ts">
  import Edit from "#lib/edit/Edit.svelte";
  import { t } from "#lib/i18n/t.ts";
  import { humanise } from "#lib/schema/labels.ts";
  import { session } from "#lib/session.svelte.ts";
  import { isUsers } from "#lib/users/users.ts";

  const me = $derived(session.me);
  // Q6: a caller whose schema list leaves out users gets no form, only what `me` says.
  const form = $derived(session.schemas.some((e) => isUsers(e.schema.slug)));
</script>

{#if me}
  {#if form}
    <Edit mode="edit" slug="users" id={me.id} account />
  {:else}
    <main>
      <h2>{t("account.tab.profile")}</h2>
      <p>{t("account.emailIs", { email: me.email })}</p>
      <p>{t("account.role", { role: humanise(me.role) })}</p>
      <p>{t("account.profile.hidden")}</p>
    </main>
  {/if}
{/if}

<style>
  main {
    padding: 0 1rem;
  }
</style>
