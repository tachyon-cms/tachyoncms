<script lang="ts">
  import type { HTMLInputAttributes } from "svelte/elements";
  import { t } from "#lib/i18n/t.ts";

  let {
    value = $bindable(""),
    input = $bindable(),
    showLabel = t("signIn.showLabel"),
    ...rest
  }: { value?: string; input?: HTMLInputElement; /** The Show button's name, when a form has two. */ showLabel?: string } & HTMLInputAttributes = $props();
  let shown = $state(false);

  // Hidden again on submit, so the password isn't left on screen after signing in.
  $effect(() => {
    const form = input?.form;
    const hide = () => (shown = false);
    form?.addEventListener("submit", hide);
    return () => form?.removeEventListener("submit", hide);
  });
</script>

<span class="password">
  <input {...rest} bind:this={input} bind:value type={shown ? "text" : "password"} spellcheck="false" />
  <button type="button" aria-pressed={shown} aria-label={showLabel} onclick={() => (shown = !shown)}>
    {t("signIn.show")}
  </button>
</span>

<style>
  .password {
    display: flex;
    gap: 0.5rem;
  }
  .password input {
    flex: 1;
    min-width: 0;
  }
</style>
