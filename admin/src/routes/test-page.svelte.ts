// A reactive stand-in for `$app/state`'s page, so a test can navigate by setting `url`.
// `url` is replaced whole on each navigation, never changed in place, as SvelteKit's is.
// eslint-disable-next-line svelte/prefer-svelte-reactivity
export const page = $state({ state: {}, params: { slug: "posts" } as Record<string, string>, url: new URL("https://cms.test/admin/collections/posts/") });
