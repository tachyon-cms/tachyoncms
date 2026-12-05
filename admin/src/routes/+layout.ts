// A single-page app: the server sends index.html for every admin path and the
// browser renders it, so nothing runs or is prerendered at build time.
export const ssr = false;
export const prerender = false;
export const trailingSlash = "always";
