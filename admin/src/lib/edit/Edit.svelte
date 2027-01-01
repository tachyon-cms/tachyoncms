<script lang="ts">
  import { setContext, tick, untrack } from "svelte";
  import { SvelteMap, SvelteSet } from "svelte/reactivity";
  import { beforeNavigate, goto } from "$app/navigation";
  import { resolve } from "$app/paths";
  import { page } from "$app/state";
  import { ApiError } from "#lib/api/errors.ts";
  import { type Autosaver, autosaver } from "#lib/edit/autosave.ts";
  import PublishBox, { type AutoState } from "#lib/edit/PublishBox.svelte";
  import { onStale, type StaleChoice } from "#lib/edit/stale.ts";
  import StaleDialog from "#lib/edit/StaleDialog.svelte";
  import DocFooter from "#lib/edit/DocFooter.svelte";
  import Permalink from "#lib/edit/Permalink.svelte";
  import {
    cancelSchedule,
    createDraft,
    diffOf,
    type DocAccess,
    getSchedule,
    isCreateRedirect,
    loadDocument,
    pathOf,
    publish,
    putSchedule,
    readDoc,
    replaceFile,
    editImage,
    save as saveForm,
    type Target,
    unpublish,
    type Unsaved,
  } from "#lib/edit/save.ts";
  import { accessPath, type Button, type Diff, legacyStatus, publishState, type Schedule, zonedTime } from "#lib/edit/state.ts";
  import { browserZone } from "#lib/fields/dates.ts";
  import { failuresOf } from "#lib/fields/invalid.svelte.ts";
  import Fields from "#lib/fields/Fields.svelte";
  import { isLayout, prune, splitSidebar, whereConditionsHold } from "#lib/fields/layout.ts";
  import { adminOf, FORM, type FieldState, type FormContext } from "#lib/fields/props.ts";
  import { editorFor } from "#lib/fields/registry.ts";
  import { clientCheck } from "#lib/form/checks.ts";
  import { conditionHolds } from "#lib/form/conditions.ts";
  import { mapErrors, place, type SummaryItem } from "#lib/form/errors.ts";
  import { canonicalJson } from "#lib/form/canonical.ts";
  import { createForm, type Form } from "#lib/form/form.svelte.ts";
  import { defaultsToCaller } from "#lib/form/values.ts";
  import { t } from "#lib/i18n/t.ts";
  import { accountHref, builderHref, docHref, historyHref, listHref } from "#lib/nav.ts";
  import { countVersions } from "#lib/history/versions.ts";
  import { createLock, type Holder, type Lock, type LockEvent, lockHeaders, lockSeconds } from "#lib/locks/lock.ts";
  import { locksText } from "#lib/locks/text.ts";
  import FilePanel from "#lib/media/FilePanel.svelte";
  import { uploadOf } from "#lib/media/upload.ts";
  import { labelOf } from "#lib/schema/labels.ts";
  import { dataFields } from "#lib/schema/data-fields.ts";
  import { titleField, titleOf } from "#lib/schema/title.ts";
  import { beforeSignOut, can, errorText, heldRequest, refreshAccess, session, type Field, type Problem, type SchemaEntry } from "#lib/session.svelte.ts";
  import Banner from "#lib/ui/Banner.svelte";
  import ErrorSummary from "#lib/ui/ErrorSummary.svelte";
  import type { Role } from "#lib/users/roles.ts";
  import NoUsers from "#lib/users/NoUsers.svelte";
  import { accountBody, type AccountChanges, isSelf, isUsers, type Loaded } from "#lib/users/users.ts";

  // The edit and create screens (D15): the fields, and the publish box beside them.
  // shortcut: the kinds later steps edit are left out (what isn't shown isn't sent).

  type Obj = Record<string, unknown>;

  // A global is edited as a stored document is: no create, no trash; its first save makes it.
  // `slug` and `id` default to the route's; the Account page passes them, with `account` (U7).
  let {
    mode: opened,
    global = false,
    slug: slugProp,
    id: idProp,
    account = false,
  }: { mode: "create" | "edit"; global?: boolean; slug?: string; id?: string; account?: boolean } = $props();
  // A new document an autosave made: the screen stays and edits it from then on (D15).
  let createdId = $state("");
  const mode = $derived(createdId ? "edit" : opened);
  const slug = $derived(slugProp ?? page.params.slug ?? "");
  const openedId = $derived(opened === "edit" ? (idProp ?? page.params.id ?? "") : "");
  const id = $derived(openedId || createdId);
  // The D2 gate, a permission gate outside D3's U table: without the users ability a user's
  // screen says so, and with no entry nothing is loaded. Not on Your account (C8).
  const users = $derived(isUsers(slug));
  const denied = $derived(users && !account && !session.access?.users);
  // The collection whose create screen has a form open: losing `create` under it (D19) keeps
  // what's typed, and says so, rather than reading as not found.
  let createOpen = $state("");
  // Hidden collections still open by address; globals, blocks and unknown slugs don't.
  const entry = $derived(
    denied
      ? undefined
      : session.schemas.find(
      (e) =>
        e.schema.slug === slug &&
        (e.schema.kind ?? "collection") === (global ? "global" : "collection") &&
        (opened === "create" ? can(slug, "create") || createOpen === slug : can(slug, "read")),
    ),
  );
  const schema = $derived(entry?.schema);
  const label = $derived(schema ? labelOf(schema) : { singular: "", plural: "" });
  const cantCreate = $derived(mode === "create" && !!entry && !can(slug, "create"));
  // In a sentence: "Edit article", but "Edit FAQ".
  const inline = $derived(/^.[a-z]/.test(label.singular) ? label.singular.charAt(0).toLowerCase() + label.singular.slice(1) : label.singular);
  const drafts = $derived(!!schema?.versions?.drafts);
  // An upload collection's file (D18): picked on create to go with the first save, which
  // sends it as multipart; replaced on its own after.
  const upload = $derived(schema ? uploadOf(schema) : undefined);
  let file = $state<File | null>(null);
  let sending = $state<{ loaded: number; total: number } | null>(null);
  const needsFile = $derived(!!upload && mode === "create" && upload.filesRequiredOnCreate !== false && !upload.hideFileInputOnCreate);
  const isFile = (path: string) => !!upload && (path === "file" || path.startsWith("file."));
  // `hideFileInputOnCreate` leaves no panel to show the file's errors in, so they're plain text in
  // the summary. The option only works with `filesRequiredOnCreate: false`; otherwise the server
  // refuses every create made here, and says so.
  const filePanel = $derived(!!upload && !global && !(mode === "create" && upload.hideFileInputOnCreate));

  let form = $state.raw<Form>();
  let access = $state.raw<DocAccess>();
  let loadError = $state<Problem>();
  // Opened as its published copy: the draft isn't the caller's to read, nor the post to change.
  let liveCopy = $state(false);
  // Someone else holds the lock (D9): the form stays read only until a take over.
  let heldBy = $state.raw<Holder | null>(null);
  // The LockedDialog's question while it's open, and the dialog itself, loaded only then.
  let lockAsk = $state.raw<{ by: Holder; lastActive: string; self: boolean }>();
  let LockedDialog = $state<typeof import("#lib/locks/LockedDialog.svelte").default>();
  // locks.json is loaded: the banner and the publish box's line can say who holds it.
  let lockWords = $state(false);
  let lockError = $state<Problem>();
  // Someone took the lock from this tab (D9): the form goes read only, autosave stops, and the
  // TakenBanner, loaded only then, keeps what was typed to copy until Take back.
  let taken = $state.raw<{ by: Holder; mode: "taken" | "retake" | "self" | "otherTab" } | null>(null);
  let TakenBanner = $state<typeof import("#lib/locks/TakenBanner.svelte").default>();
  let changedText: typeof import("#lib/locks/changes.ts").changedText | undefined;
  // When this screen last saved, or opened the document: the banner's "since".
  let savedAt = $state("");
  const holder = $derived(heldBy ?? taken?.by ?? null);
  // Held by you, in another tab [B2].
  const lockSelf = $derived(!!holder && holder.id === session.me?.id);
  // The publish box's read-only line while someone holds the lock, once locks.json is loaded.
  const lockLine = $derived(holder && lockWords ? (lockSelf ? t("locks.otherTab") : t("locks.editingThis", { name: holder.name?.trim() || t("locks.someone") })) : "");
  let lock: Lock | undefined;
  // The open document's full read (document, access, schedule, diff), for a Take over.
  let reread: (() => Promise<boolean>) | undefined;
  let taking = false;
  // The take failed outright (P32): the form stays editable, a status says so, and the next
  // activity tries again.
  let lockFailed = false;
  let lockUnsure = $state("");
  let retrying = false;
  let problem = $state<Problem>();
  let saving = $state(false);
  // Set on the way out after a trash, which the leave guard has no reason to stop.
  let leaving = false;
  let status = $state("");
  // What a save did that stays on screen as well as being read out: a user invited or a new password set.
  let notice = $state("");
  // A restore's "“Spring sale” is back." (D8), put into its live region once that's mounted, so
  // it's read out rather than already there (D12).
  let said = $state("");
  // A create of a user whose answer never came: they may have been added.
  let lost = false;
  // Said once the Account box's live region is there to say it.
  let pending = "";
  $effect(() => {
    if (!accountBox || !pending) return;
    const text = pending;
    pending = "";
    void tick().then(() => (status = text));
  });
  // The publish box's view of the document (D15): the latest read or write answer, whether the
  // draft differs from the published copy, what's scheduled, and whether a save came since.
  let stored = $state.raw<Obj | null>(null);
  let diff = $state.raw<Diff | null>(null);
  let sched = $state.raw<Schedule | null>(null);
  let waiting = $state(false);
  let busy = $state<Button | null>(null);
  let scheduleErrors = $state<{ publishAt?: string[]; unpublishAt?: string[] }>({});
  // Reads that failed, so the box says so instead of showing a guess.
  let schedUnknown = $state(false);
  let diffUnknown = $state(false);
  let formEl = $state<HTMLFormElement>();
  let title = $state<HTMLElement>();
  let summary = $state<HTMLElement>();
  let failures = $state.raw<SummaryItem[]>([]);
  // Messages by the data path of the field showing them, until it's edited.
  const fieldErrors = new SvelteMap<string, string[]>();
  // Your own account (U7): the page's layout is the Account page's.
  const accountMode = $derived(account && users);
  // U6 (R2): your own account is changed on Your account, never from the users screens. Until
  // the move lands, your box is your own: your role is text, never a choice.
  const own = $derived(users && isSelf(id));
  $effect(() => {
    if (own && !account) void goto(accountHref(), { replaceState: true });
  });
  // Every users edit (U5): the Account box's email and role live outside the profile, so
  // they're kept here and go in the one Save, in place of the publish box (C9).
  let AccountBox = $state<typeof import("#lib/users/AccountBox.svelte").default>();
  let accountBox = $state<{ confirmed: (opener?: HTMLElement) => Promise<boolean>; problems: () => { path: string; message: string }[] }>();
  let boxError = $state<Problem>();
  // Some browsers keep a failed import, so after a second failure only a reload can load it.
  let boxFailures = $state(0);
  let roles = $state.raw<Role[]>([]);
  let loaded = $state.raw<Loaded | null>(null);
  let changes = $state.raw<AccountChanges>({});
  const accountKeys = $derived(users ? accountBody(loaded, changes) : {});
  // A new account's role and password start filled in (D6): of the box, only an email typed is a change.
  const dirty = $derived(!!form?.dirty || (loaded ? Object.keys(accountKeys).length > 0 : !!changes.email));
  const accountOf = (doc: Obj): Loaded => ({ email: typeof doc.email === "string" ? doc.email : "", role: typeof doc.role === "string" ? doc.role : "" });
  /** The Account box and the roles, lazily (C12: roles.ts stays out of this screen's chunk).
   * Without the roles the role is its slug; without the box, the banner offers to try again. */
  function loadBox() {
    boxError = undefined;
    void Promise.all([
      import("#lib/users/AccountBox.svelte"),
      readRoles(),
    ]).then(
      ([m]) => (AccountBox = m.default),
      (err: unknown) => {
        boxError = errorText(err);
        boxFailures++;
      },
    );
  }
  $effect(() => {
    if (users && !AccountBox) untrack(loadBox);
  });
  /** Reads the roles; a choice the list no longer has goes back to theirs. A failed read keeps the last. */
  const readRoles = () =>
    import("#lib/users/roles.ts")
      .then((m) => m.listRoles())
      .then(
        (r) => {
          roles = r;
          // A new account goes back to Viewer (D6's default), never to no role at all.
          if (changes.role !== undefined && !r.some((x) => x.slug === changes.role)) changes = { ...changes, role: mode === "create" ? "viewer" : undefined };
        },
        () => {},
      );
  // What the editors read of the form: whether it's new, the links' titles, the fields, and the
  // schema list they're drawn from (the stored one, on this screen).
  const context = $state<FormContext>({ mode: "edit", links: new SvelteMap(), fields: [], schemas: session.schemas, invalid: new SvelteMap(), open: new SvelteSet() });
  setContext(FORM, context);
  // Signing in again reads the schemas anew; the form follows, as it did reading the session.
  $effect.pre(() => {
    context.schemas = session.schemas;
  });

  const found = $derived(!!entry);
  $effect(() => {
    const [s, i, has, m] = [slug, openedId, found, opened];
    // Only those: what loading reads and writes (the form's own state) mustn't run it again.
    // The entry, its drafts and `session.access` are read untracked: a role change reloads them
    // under an open form (D19), and what's typed outlives it. `fields` re-prunes on its own;
    // whether drafts are read changes on the next open.
    return untrack(() => load(s, i, has ? entry : undefined, m, drafts && can(s, "readDrafts")));
  });

  function load(s: string, i: string, e: SchemaEntry | undefined, m: "create" | "edit", draft: boolean) {
    // A password write held for the last document is never sent once another opens.
    keysCtl?.abort();
    keysCtl = undefined;
    form = access = loadError = problem = staleAsk = lockAsk = lockError = undefined;
    heldBy = taken = null;
    lockFailed = false;
    lockUnsure = "";
    createdId = "";
    auto = null;
    held = liveCopy = false;
    stored = diff = sched = null;
    waiting = schedUnknown = diffUnknown = false;
    file = sending = null;
    scheduleErrors = {};
    status = notice = pending = said = "";
    failures = [];
    fieldErrors.clear();
    changes = {};
    // A confirm left open by a box that went with the last document can't hold Save shut.
    asking = lost = false;
    loaded = null;
    createOpen = e && m === "create" ? s : "";
    if (!e) return;
    // What the create screen handed over, taken off the history entry at once, so leaving
    // before the load ends can't have Back replay it.
    const made = m === "edit" && !!page.state.created;
    const published = !!page.state.published;
    const handed = made ? page.state.unsaved : undefined;
    const invited = made ? page.state.invited : undefined;
    // The trashed view's Restore landed here (D8): said once, as Create's handover is.
    const back = m === "edit" ? page.state.restored : undefined;
    // eslint-disable-next-line svelte/no-navigation-without-resolve
    if (made || back) void goto(page.url.href, { shallow: true, replace: true, state: {} });
    // The handovers belong to the first read only: a Take over's read again replays none.
    let first = true;
    const start = (doc: Obj | null, a: DocAccess) => {
      const [left, created, restored] = first ? [handed, made, back] : [undefined, false, undefined];
      first = false;
      savedAt = new Date().toISOString();
      access = a;
      stored = doc;
      loaded = doc && accountOf(doc);
      // Typing the create screen couldn't store: put back over what was loaded, on the
      // `updatedAt` it was sent with.
      form = createForm(e, left && doc ? { ...doc, updatedAt: left.updatedAt } : doc, m, () => context.schemas, a.fields);
      if (left) {
        form.values = structuredClone(left.values);
        // Nothing differs from what's stored: the save landed after all (its answer was
        // lost), so the stored `updatedAt` is the one to go on.
        if (!form.dirty) form = createForm(e, doc, m, () => context.schemas, a.fields);
      }
      Object.assign(context, { mode: m, links: form.links, fields: e.schema.fields, source: e.schema.slug });
      if (created) void arrived(left, published, invited);
      // Focus starts on the title, as after Create's handover.
      if (restored)
        void tick().then(() => {
          said = restored;
          title?.focus();
        });
    };
    if (m === "create") {
      // Nothing is stored yet for a document's own answer to judge.
      start(null, { fields: session.access?.collections[s]?.fields });
      return;
    }
    const ctl = new AbortController();
    const read = () => loadDocument(s, i, { draft, signal: ctl.signal, global })
      .then(async ({ doc, access: a, published: p }) => {
        liveCopy = !!p;
        if (draft && !p) {
          const where = { slug: s, id: i, global };
          const published = doc.status === "published" && !legacyStatus(e.schema);
          // A failed read is said in the box, not guessed at; an abort ends the load.
          const failed = (err: unknown) => {
            if (err instanceof DOMException && err.name === "AbortError") throw err;
            return undefined;
          };
          const [sc, d] = await Promise.all([
            getSchedule(where, ctl.signal).catch(failed),
            published ? diffOf(where, ctl.signal).catch(failed) : null,
          ]);
          [sched, schedUnknown] = [sc ?? null, sc === undefined];
          [diff, diffUnknown] = [d ?? null, d === undefined];
        }
        start(doc, a);
        return true;
      })
      .catch((err: unknown) => {
        if (!(err instanceof DOMException && err.name === "AbortError")) loadError = errorText(err);
        return false;
      });
    reread = read;
    // Users never lock [B3], nor does a caller who can't change the document (P14).
    const seconds = !account && can(s, "update") ? lockSeconds(e.schema) : null;
    if (seconds === null) {
      void read();
      return () => ctl.abort();
    }
    const l = (lock = createLock({ path: pathOf({ slug: s, id: i, global }), seconds, me: session.me?.id ?? "", on: onLock }));
    // The take first, so the copy read is never older than it [B8]. A take that fails outright
    // leaves the document unlocked here; the server still checks every write.
    void l
      .take()
      .catch(() => null)
      .then((ev) => {
        if (ctl.signal.aborted) return;
        if (!ev) void unsure();
        else if (ev.kind === "locked") void locked(ev);
        return read();
      });
    return () => {
      ctl.abort();
      l.stop();
      if (lock === l) lock = undefined;
    };
  }

  /** What the lock loop says after the first take, which the load handles: a renew or a write
   * found it taken, or a re-take after a lapse found someone [B5]. A lapse itself is quiet (R7). */
  function onLock(ev: LockEvent) {
    if (ev.kind === "taken") void tookAway(ev.by, ev.by.id === session.me?.id ? "self" : "taken");
    else if (ev.kind === "locked" && ev.retake) void tookAway(ev.by, ev.self ? "otherTab" : "retake");
  }

  /** The form goes read only and the TakenBanner says who, once its words and code load. */
  async function tookAway(by: Holder, mode: "taken" | "retake" | "self" | "otherTab") {
    taken = { by, mode };
    lockAsk = lockError = undefined;
    try {
      const [b, c] = await Promise.all([import("#lib/locks/TakenBanner.svelte"), import("#lib/locks/changes.ts"), locksText().then(() => (lockWords = true))]);
      [TakenBanner, changedText] = [b.default, c.changedText];
    } catch (err) {
      lockError = errorText(err);
    }
  }

  /** A write refused with 423 (D9): someone took over or holds a lapsed lock. Not a problem to
   * show: the lock says it was taken, and the banner follows. */
  function lockRefused(err: unknown): boolean {
    if (!lock || !(err instanceof ApiError && err.status === 423 && err.code === "locked")) return false;
    lock.taken((err.extra.lockedBy as Holder | null | undefined) ?? { id: "", name: null });
    return true;
  }

  /** Any input, click or key in the form keeps the lock renewing (R7), and after a failed take
   * takes again (P32). */
  function onActivity() {
    lock?.activity();
    void activity();
  }
  $effect(() => {
    const el = formEl;
    if (!el) return;
    // Listened for here: svelte-check refuses click and key handlers on a <form>.
    for (const k of ["input", "click", "keydown"]) el.addEventListener(k, onActivity);
    return () => {
      for (const k of ["input", "click", "keydown"]) el.removeEventListener(k, onActivity);
    };
  });

  /** The form goes read only, and the dialog says who holds it once its words and code load. */
  async function locked(ev: { by: Holder; lastActive: string; self: boolean }) {
    heldBy = ev.by;
    taken = null;
    lockError = undefined;
    try {
      const [m] = await Promise.all([import("#lib/locks/LockedDialog.svelte"), locksText().then(() => (lockWords = true))]);
      LockedDialog = m.default;
      if (heldBy === ev.by) lockAsk = ev;
    } catch (err) {
      lockError = errorText(err);
    }
  }

  /** A take that failed outright (P32): said in the status region, filled after it's mounted. */
  async function unsure() {
    lockFailed = true;
    try {
      await locksText();
      await tick();
      if (lockFailed) lockUnsure = t("locks.unsure");
    } catch (err) {
      lockError = errorText(err);
    }
  }

  /** After a failed take, the next activity on the form takes again; a take that answers ends
   * the doubt, and one that finds someone else asks as opening would have. */
  async function activity() {
    const l = lock;
    if (!lockFailed || retrying || !l) return;
    retrying = true;
    try {
      const ev = await l.take();
      if (lock !== l) return;
      lockFailed = false;
      lockUnsure = "";
      if (ev.kind === "locked") await locked(ev);
    } catch {
      // Still unsure: the status stays, and the next activity tries again.
    } finally {
      retrying = false;
    }
  }

  /** Take over, Edit here or a confirmed Take back: take the lock from whoever holds it, read
   * their last save, then edit (D9). Someone else taking it meanwhile asks again. */
  async function takeOver() {
    const l = lock;
    if (!l || taking) return;
    taking = true;
    try {
      const ev = await l.take(true);
      if (lock !== l) return;
      if (ev.kind === "locked") return void (await locked(ev));
      // Their last save, with access, schedule and diff read afresh; a failed read says so and
      // the form stays read only.
      const ok = await reread?.();
      if (lock !== l) return;
      // The banner keeps Take over to try again, and the load error shows above it. After a Take
      // back this tab holds the lock again, so the TakenBanner goes and only the error stays.
      if (!ok) return void ([lockAsk, taken] = [undefined, null]);
      lockAsk = undefined;
      heldBy = taken = null;
      await tick();
      title?.focus();
    } catch (err) {
      lockAsk = undefined;
      lockError = errorText(err);
    } finally {
      taking = false;
    }
  }

  /** View only: the dialog closes, the banner stays, and focus starts at the title. */
  async function viewOnly() {
    lockAsk = undefined;
    await tick();
    title?.focus();
  }

  const action = $derived(mode === "create" ? "create" : "update");
  // Access answers are by data path, so a field in a row or tab is looked up where its value sits.
  const shown = (f: Field, path: string) => !!editorFor(f) && (isLayout(f) || (!!f.name && access?.fields?.[path]?.read === true));
  const fields = $derived(form ? prune(schema?.fields ?? [], shown, context.schemas) : []);
  const columns = $derived(splitSidebar(fields));
  // Access answers name a field in a list's rows without the row's index (`items.label`).
  const answer = (path: string) => access?.fields?.[accessPath(path)];
  const readOnly = (f: Field, path: string) =>
    answer(path)?.[action] !== true || !!adminOf(f).readOnly || !!f.virtual || (mode === "edit" && access?.update !== true) || !!holder;
  const fieldState = (f: Field, path: string): FieldState => ({
    readOnly: readOnly(f, path),
    errors: fieldErrors.get(path) ?? [],
    access: { create: answer(path)?.create === true, update: answer(path)?.update === true },
    // A create sends only what it holds, so no type locks it.
    locked: mode === "edit" ? { blocks: answer(path)?.lockedBlocks ?? [], uploads: answer(path)?.lockedUploads ?? [] } : undefined,
  });
  context.fieldState = fieldState;
  context.doc = () => form?.values ?? {};
  context.errorPaths = () => [...fieldErrors.keys(), ...context.invalid.keys()];
  context.edited = (path) => {
    for (const k of fieldErrors.keys()) if (k === path || k.startsWith(`${path}.`)) fieldErrors.delete(k);
  };

  /** Just made on the create screen, which this one replaced. Says so and starts focus here,
   * rather than on the page itself; or shows why what was typed meanwhile wasn't saved. */
  async function arrived(left: Unsaved, published: boolean, invited?: { name: string; email: string }) {
    if (left) {
      await refused(new ApiError(left.error));
      // The publish went through; only what was typed after it wasn't stored.
      if (published) status = t("publish.published");
      // The summary took focus when there is one.
      if (!failures.length) title?.focus();
      return;
    }
    // The create screen loaded the Account box, and with it the words (D6).
    notice = invited ? t("account.user.invited", invited) : "";
    status = invited ? "" : published ? t("publish.published") : t("edit.saved");
    // Into the box's live region once it's mounted, so it's read out rather than already there.
    if (invited && accountBox) void tick().then(() => (status = notice));
    else if (invited) pending = notice;
    await tick();
    title?.focus();
  }

  /** A save the server refused or never answered: what it said, and each field it named. A
   * link the server can't match (`missing-link`) names each such field (D15), in words that
   * fit every reason the server gives that answer: a draft, the Trash, gone, or outside the
   * field's `filterOptions`. */
  async function refused(err: unknown) {
    // Left while it was held: nothing was sent, and there's nowhere to say so.
    if (err instanceof DOMException && err.name === "AbortError") return;
    if (lockRefused(err)) return;
    // A new user whose answer never came may exist (D20 Network): said so, and a retry's 409
    // isn't taken for someone else's account. Nothing is sent again by itself.
    if (users && mode === "create" && err instanceof ApiError && (err.status === 0 || err.status >= 500)) {
      lost = true;
      const p = errorText(err);
      problem = { ...p, text: `${p.text} ${t("account.user.lost")}` };
      return;
    }
    // S19 [Q5]: matched by its code, never its sentence; any other 403 is the server's to word.
    if (accountMode && err instanceof ApiError && err.status === 403 && err.code === "current_password")
      return showErrors([{ path: "currentPassword", message: t("account.profile.wrongPassword") }]);
    // The address is in use: said under Email (D5), whatever else went with it.
    if (users && err instanceof ApiError && err.status === 409 && err.code === "email_taken")
      return showErrors([{ path: "email", message: mode !== "create" ? errorText(err).text : lost ? t("account.user.lostTaken") : t("account.user.emailTaken") }]);
    // A role deleted elsewhere: the list is read again, so the select stops offering it (D5).
    if (users && err instanceof ApiError && err.errors.some((e) => e.path === "role")) void readRoles();
    problem = err instanceof ApiError && err.status === 0 ? { text: t("save.failed") } : errorText(err);
    await tick();
    if (!(err instanceof ApiError) || !err.errors.length) return;
    if (err.code !== "missing-link") return showErrors(err.errors);
    // The entry for errors past the cap has no path, and stays as the server words it.
    const linkMessage = t("save.missingLinkField");
    await showErrors(err.errors.map((x) => (x.path ? { ...x, message: linkMessage } : x)));
    failures = failures.map((f) => (f.message === linkMessage ? { ...f, label: "", message: t("save.missingLink", { label: f.label }) } : f));
  }

  /** Shows `errors` on the form (D13): each on its field, what holds it opened, all listed in the
   * summary, which takes focus. Entries an editor couldn't read are its own to show. */
  async function showErrors(errors: { path: string; message: string }[]) {
    // What's said of the account keys shows in the Account box, and of the file in its panel;
    // the summary links to both.
    // Safe in fieldErrors: the users schema can't have a field named after an account key.
    const box = users ? errors.filter((e) => ["email", "currentPassword", "role", "password"].includes(e.path)) : [];
    for (const e of box) fieldErrors.set(e.path, [...(fieldErrors.get(e.path) ?? []), e.message]);
    const own = errors.filter((e) => isFile(e.path));
    const mapped = mapErrors(errors.filter((e) => !isFile(e.path) && !box.includes(e)), fields, { doc: form?.values ?? {}, schema: schema?.fields ?? [] }, context.schemas);
    for (const [p, messages] of mapped.byPath) if (!context.invalid.has(p)) fieldErrors.set(p, messages);
    if (own.length) fieldErrors.set("file", own.map((e) => e.message));
    openAll(mapped.open);
    failures = [
      ...box.map((e) => ({ label: { email: t("account.email"), role: t("account.user.role"), password: t("account.user.password") }[e.path] ?? t("account.currentPassword"), message: e.message, target: e.path })),
      ...own.map((e) => ({ label: t("media.file"), message: e.message, ...(filePanel && { target: "file" }) })),
      ...mapped.summary,
    ];
    await tick();
    summary?.focus();
  }

  /** Opens each container, even one asked for before and closed since. */
  function openAll(containers: Iterable<unknown>) {
    context.open?.clear();
    for (const c of containers) context.open?.add(c);
  }

  /** A summary link: opens what holds the field, then focuses its first control (a control
   * inside something closed can't take focus). */
  async function reveal(target: string) {
    openAll(place(fields, target, { doc: form?.values ?? {} }, context.schemas)?.containers ?? []);
    await tick();
    const holder = document.querySelector(`[data-path="${CSS.escape(target)}"]`);
    holder?.querySelector<HTMLElement>("input, select, textarea, button, [tabindex]")?.focus();
  }
  const at = (obj: unknown, path: string) => path.split(".").reduce<unknown>((v, k) => (v as Obj | undefined)?.[k], obj);
  // Neither a `$user.id` field nor a slug made from another field holds anything until the
  // server fills it on create.
  const filledByServer = (f: Field) => mode === "create" && (defaultsToCaller(f) || (f.type === "slug" && !!f.from));
  // A users schema needn't have labels, which would read "Add new users".
  const addNew = $derived(users ? t("edit.addUser") : t("edit.addNew", { label: inline }));
  const heading = $derived(
    mode === "create"
      ? addNew
      : schema && form && !global
        ? titleOf(schema, { ...form.baseline, id })
        : label.singular,
  );
  // The permalink line sits under the title field, or above the fields when that's in a
  // layout; a global has no address of its own.
  const url = $derived(!global && typeof schema?.url === "string" ? schema.url : null);
  const titleAt = $derived(schema ? columns.main.findIndex((f) => f.name === titleField(schema)) + 1 : 0);
  const slugName = $derived(schema ? dataFields(schema.fields).find((f) => f.type === "slug")?.name : undefined);
  // [Edit] only where the slug can be changed: shown, and neither it nor the form read-only.
  const slugEditable = $derived.by(() => {
    const f = slugName ? dataFields(fields).find((d) => d.name === slugName) : undefined;
    return !!f && editable && !readOnly(f, f.name!);
  });
  // What the footer names; a global's id is its collection's.
  const docId = $derived(global ? (typeof form?.baseline.id === "string" ? form.baseline.id : "") : mode === "edit" ? id : "");
  const apiUrl = $derived(
    mode === "create" || schema?.admin?.hideAPIURL
      ? null
      : `/api/${global ? `globals/${encodeURIComponent(slug)}` : `${encodeURIComponent(slug)}/${encodeURIComponent(id)}`}${liveCopy ? "" : "?draft=true"}`,
  );

  /** Starts an action on the form: clears what the last one said, then checks the values as
   * the server will. A draft save checks as a draft, where `required` waits for publishing:
   * the server's `write_copy` (access.rs) and `mode_for` (documents.rs). False when a field
   * needs fixing first, which the summary then lists. */
  function begin(draft: boolean): boolean {
    if (!form || !schema || saving) return false;
    reset();
    // An entry an editor couldn't read, at any depth, left the value as it was, so its field
    // isn't checked: the editor shows its own message, which the summary repeats.
    // A field a condition hides can't be fixed, so it isn't checked (D13).
    const found = failuresOf(whereConditionsHold(fields, form.values, context.schemas), context.invalid, (f, path) => {
      if (readOnly(f, path) || filledByServer(f)) return;
      return clientCheck(f, at(form!.values, path), { draft });
    }, context.schemas, form.values);
    if (needsFile && !file) found.unshift({ path: "file", message: t("media.fileRequired") });
    // D14: a new email needs your current password, unless you manage users.
    if (accountKeys.email && session.access?.users !== true && !accountKeys.currentPassword) found.unshift({ path: "currentPassword", message: t("account.currentRequired") });
    found.push(...(accountBox?.problems() ?? []));
    if (!found.length) return true;
    void showErrors(found);
    return false;
  }

  /** Clears what the last action said: its message, the summary and each field's errors. */
  function reset() {
    status = notice = said = "";
    problem = undefined;
    scheduleErrors = {};
    fieldErrors.clear();
    // Focusing the summary takes focus from the field, whose leaving shows its own message.
    failures = [];
  }

  // One write at a time, autosaves too: each waits for the one before it to land, so every
  // write goes on the `updatedAt` the last answer gave.
  let chain: Promise<unknown> = Promise.resolve();
  function serial<T>(fn: () => Promise<T>): Promise<T> {
    const next = chain.then(fn);
    chain = next.catch(() => {});
    return next;
  }

  // The stale dialog's question, while it's open.
  let staleAsk = $state<{ changed: { theirs: string[]; both: string[] }; answer: (c: StaleChoice) => void; returnTo: HTMLElement | null; publishing: boolean }>();
  // What had focus when a box action began, before its buttons were disabled.
  let actionFocus: HTMLElement | null = null;
  // A click doesn't focus a button in Safari: the button last clicked stands in for focus.
  let clicked: HTMLElement | null = null;
  const focused = () => (document.activeElement instanceof HTMLElement && document.activeElement !== document.body ? document.activeElement : clicked);
  /** Runs `act`; a stale answer (409 `stale`) reads the document again and retries silently when
   * only the time moved, else asks whose version stays (D15). Undefined when kept or reloaded. */
  async function withStale<T>(act: () => Promise<T>, publishing = false): Promise<T | undefined> {
    try {
      return await act();
    } catch (err) {
      if (!(err instanceof ApiError && err.code === "stale") || !form || !entry) throw err;
      // D5 Stale: an account changed there stops the save, whatever the form says, so the
      // take-Admin confirm and D9 are judged again on what's stored.
      const moved = new Error("account changed");
      const refetch = async () => {
        const doc = await readDoc(target, drafts && can(slug, "readDrafts"));
        const now = accountOf(doc);
        if (users && loaded && (now.email !== loaded.email || now.role !== loaded.role)) {
          const password = changes.password;
          // Nothing typed in the profile: it's read again too, so the heading and the notes name
          // them as stored. Typing stays, and the next save asks whose profile changes stay.
          if (form?.dirty) loaded = now;
          else reload(doc);
          changes = password === undefined ? {} : { password };
          throw moved;
        }
        return doc;
      };
      let got;
      try {
        got = await onStale(form, refetch, act, (changed) => new Promise<StaleChoice>((answer) => (staleAsk = { changed, answer, returnTo: actionFocus, publishing })));
      } catch (e) {
        if (e !== moved) throw e;
        problem = { text: t("account.user.changedThere") };
        return undefined;
      }
      // Theirs, read whole as opening reads it: access, schedule and diff afresh.
      if (got.outcome === "reloaded") {
        changes = {};
        // A failed read still shows theirs, so autosave doesn't meet the stale answer again.
        if (!(reread && (await reread()))) reload(got.doc);
      }
      // Kept: an autosave would only ask again every interval, so it waits for a save by hand.
      held = got.outcome === "kept";
      return got.outcome === "retried" || got.outcome === "mine" ? got.value : undefined;
    }
  }
  function choose(c: StaleChoice) {
    const ask = staleAsk;
    staleAsk = undefined;
    ask?.answer(c);
  }
  /** Shows the stored document in place of what was typed: the choice to take theirs. */
  function reload(doc: Obj) {
    if (!entry) return;
    form = createForm(entry, doc, "edit", () => context.schemas, access?.fields);
    context.links = form.links;
    stored = doc;
    loaded = accountOf(doc);
    changes = {};
    if (doc.status !== "published" || legacy || !can(slug, "readDrafts")) diff = null;
    else void diffOf(target).then((d) => (diff = d), () => (diffUnknown = true));
  }

  /** Runs `act` as the box's `button`, after any write before it, showing what the server says
   * if it refuses. */
  async function run<T>(button: Button, act: () => Promise<T>): Promise<T | undefined> {
    actionFocus = focused();
    saving = true;
    busy = button;
    try {
      return await serial(() => withStale(act, button !== "saveDraft" && button !== "unpublish" && button !== "schedule"));
    } catch (err) {
      await refused(err);
    } finally {
      saving = false;
      busy = null;
      actionFocus = null;
    }
  }

  const target = $derived<Target>({ slug, id, global });

  // The Revisions line (D2): on a stored document whose versions the caller may read. null
  // while counted; 0 hides it. Counted again after each write that records a version (`recount`):
  // a save by hand, Replace file, Edit image, Publish, Unpublish and Schedule (B13); not an
  // autosave, which would ask every interval. A failed count keeps the last.
  const countable = $derived(mode === "edit" && !!schema?.versions && access?.readVersions === true && !account && !users);
  const revKey = $derived(`${global ? "g" : "c"}/${slug}/${id}`);
  let recount = $state(0);
  let counted = $state<{ key: string; n: number } | null>(null);
  $effect(() => {
    if (!countable) return;
    void recount;
    const key = untrack(() => revKey);
    const ctl = new AbortController();
    countVersions(untrack(() => target), ctl.signal).then(
      (n) => (counted = { key, n }),
      () => {},
    );
    return () => ctl.abort();
  });
  const revisions = $derived(counted?.key === revKey ? counted.n : null);
  context.read = (query) => readDoc(target, drafts && can(slug, "readDrafts"), query);

  // Autosave (D15), where the collection asks for it.
  const interval = $derived.by(() => {
    // `true`, or `{autosave: {interval}}` (the server checks the interval).
    const d = schema?.versions?.drafts as { autosave?: { interval?: number } } | boolean | undefined;
    return typeof d === "object" ? (d.autosave?.interval ?? 0) : 0;
  });
  let auto = $state<AutoState>(null);
  // This screen was taken away (a create handed over to the new document's screen): what's
  // still queued here must not write.
  let gone = false;
  // The save carrying the account keys: leaving aborts one held for re-sign-in, so a password
  // is never sent after its screen has gone (as a new key's create, D17).
  let keysCtl: AbortController | undefined;
  $effect(() => () => {
    gone = true;
    keysCtl?.abort();
  });
  // Create or Publish by hand on a new document, which makes it; the autosave doesn't as well.
  let creating = false;
  // Autosave held after "Keep editing" in the stale dialog, until a save by hand.
  let held = $state(false);
  let saver: Autosaver | undefined;
  $effect(() => {
    // A role that may create but not update would see the form turn read-only once an autosave
    // made the document, mid-typing; it creates by hand, as without autosave.
    // Only an unconditional yes: "conditional" (an Author's own, a filter) is answered by the
    // stored document, so Save draft makes it and its screen autosaves from then on.
    // A new file goes with the first save by hand: an autosave can't send it.
    const [f, ms, may] = [form, interval, mayAutosave];
    if (!f || !ms || !may) return;
    const a = autosaver(f, ms, autosend);
    saver = a;
    // A restart (the right to autosave came back) mustn't strand what's waiting.
    if (untrack(() => f.dirty)) a.poke();
    return () => {
      a.stop();
      if (saver === a) saver = undefined;
    };
  });
  // Only a change the editor made makes the form dirty, and only that waits to be saved: opening
  // a document or taking a save's answer doesn't (D17).
  // shortcut: builds the whole patch on every keystroke, as `dirty` does; upgrade both together
  // to per-field change tracking if long rich text or big block lists lag (step 19).
  $effect(() => {
    if (form && canonicalJson(form.patch()) !== "{}") untrack(() => saver?.poke());
  });

  async function autosend() {
    if (!form?.dirty || held || gone || leaving) return;
    auto = { kind: "saving" };
    try {
      const done = await serial(() =>
        withStale(async () => {
          // Queued behind another write, which may have saved it all, been answered "Keep
          // editing", or taken this screen away: then there's nothing for it to do.
          if (!form?.dirty || held || gone || leaving) return false;
          if (mode === "create") return await created();
          await saved(await saveForm(form, { slug, id, draft: drafts, global, autosave: true }), true);
          return true;
        }),
      );
      auto = done ? { kind: "saved", at: new Date().toISOString() } : null;
    } catch (err) {
      if (lockRefused(err)) return void (auto = null);
      const detail = err instanceof ApiError && err.status === 0 ? t("autosave.offline") : errorText(err).text;
      auto = { kind: "failed", detail };
      // The autosaver waits for the next change; Try again is the editor's call.
      throw err;
    }
  }

  /** A new document's first autosave: stored as a draft, and the address takes its id without
   * leaving the screen, so whoever is typing goes on typing. */
  async function created(): Promise<boolean> {
    // Create by hand is under way: it makes the document, and this screen hands over to it.
    if (creating) return false;
    const { doc, access: a } = await createDraft(form!, slug);
    // Without the document's own answer, the collection's: the server judges each write anyway.
    access = a ?? { ...access, update: can(slug, "update"), delete: false, publish: can(slug, "publish") };
    stored = doc;
    createdId = doc.id;
    context.mode = "edit";
    // `docHref` is built with resolve().
    await goto(docHref(slug, doc.id), { shallow: true, replace: true, state: {} });
    return true;
  }
  const legacy = $derived(!!schema && legacyStatus(schema));
  /** On create, the file picked, sent with the first save, its progress shown in the panel. */
  function withFile() {
    if (mode !== "create" || !file) return {};
    sending = { loaded: 0, total: file.size };
    return { file, onProgress: (loaded: number, total: number) => (sending = { loaded, total }) };
  }

  /** Replace file (D18): checked and sent as a save is, through the same queue and the same
   * stale question, carrying any unsaved changes with it. False when it wasn't sent. */
  async function onreplace(f: File, opts: { onProgress: (loaded: number, total: number) => void; signal?: AbortSignal; onHold?: () => void }) {
    if (!begin(drafts)) return false;
    actionFocus = focused();
    saving = true;
    try {
      const answer = await serial(() => withStale(() => replaceFile(form!, { slug, id, draft: drafts && can(slug, "readDrafts") }, f, opts)));
      if (answer === undefined) return false;
      await saved(answer);
      return true;
    } catch (err) {
      // Taken over: the panel keeps the old file, and the file picked is picked again after Take back.
      if (lockRefused(err)) return false;
      // The panel says it wasn't replaced; what the server said of other fields goes on them, and
      // a refusal of the whole write (no right to it, another account here) where a save's goes.
      if (err instanceof ApiError && (err.status === 403 || session.switched)) await refused(err);
      else if (err instanceof ApiError && err.errors.some((e) => !isFile(e.path))) await showErrors(err.errors.filter((e) => !isFile(e.path)));
      throw err;
    } finally {
      saving = false;
      actionFocus = null;
    }
  }
  /** Edit image: sent as Replace file is, through the same queue and stale question, with any
   * unsaved changes. False when it wasn't sent; a refusal of the edit itself is the dialog's. */
  async function onedit(edits: Obj, opts: { onHold: () => void }) {
    if (!begin(drafts)) return false;
    actionFocus = focused();
    saving = true;
    try {
      const answer = await serial(() => withStale(() => editImage(form!, { slug, id, draft: drafts && can(slug, "readDrafts") }, edits, opts)));
      if (answer === undefined) return false;
      await saved(answer);
      return true;
    } catch (err) {
      if (lockRefused(err)) return false;
      const others = err instanceof ApiError ? err.errors.filter((e) => !e.path.startsWith("uploadEdits")) : [];
      if (err instanceof ApiError && (err.status === 403 || session.switched)) await refused(err);
      else if (others.length) await showErrors(others);
      throw err;
    } finally {
      saving = false;
      actionFocus = null;
    }
  }
  // A file picked clears what was said about the file.
  $effect(() => {
    if (file) untrack(() => fieldErrors.delete("file"));
  });
  /** Saves the draft while anything is unsaved, typing during the save too, as Publish,
   * Unpublish and Schedule do first (D15): their answers replace the form's values. */
  async function saveFirst() {
    // The publish box's alone: on a users screen the Account box replaces it and saves the keys.
    while (form!.dirty) await saved(await saveForm(form!, { slug, id, draft: drafts, global }));
  }
  /** After a write that carried the account keys: what was sent is now stored, so its box
   * values clear; anything typed into the box during the save stays, still to save. */
  function accountSaved(answer: Obj, sent: AccountChanges) {
    loaded = accountOf(answer);
    changes = Object.fromEntries(Object.entries(changes).filter(([k, v]) => v !== sent[k as keyof AccountChanges]));
    // D14: the account menu follows a new name. D19's gentle reload: what reads the same keeps
    // its object, so the open form and its typing stay. A failed read leaves the old name.
    // Someone else's account changes nothing of yours (U6 keeps yours on Your account).
    if (accountMode) void refreshAccess().catch(() => {});
  }
  /** Takes a draft save's answer: a published document's draft may now differ, and a scheduled
   * publish won't ship it. */
  async function saved(answer: Obj, autosave = false) {
    if (!autosave) recount++;
    // A save by hand landed (Save, or the save before Publish, Unpublish or Schedule):
    // autosave held after "Keep editing" can go on.
    held = false;
    savedAt = new Date().toISOString();
    if (!drafts) return;
    stored = answer;
    if (sched?.publishAt) waiting = true;
    if (answer.status !== "published" || legacy || !can(slug, "readDrafts")) return;
    try {
      diff = await diffOf(target);
      diffUnknown = false;
    } catch {
      diffUnknown = true;
    }
  }

  // Asking the Account box whether to save: a second click meanwhile is the same save.
  let asking = false;
  async function save(e: SubmitEvent) {
    e.preventDefault();
    if (asking || !begin(drafts)) return;
    // D5: moving someone off Admin asks first. A click doesn't focus a button in Safari.
    asking = true;
    let ok: boolean;
    try {
      ok = await (accountBox?.confirmed(e.submitter instanceof HTMLElement ? e.submitter : undefined) ?? true);
    } finally {
      asking = false;
    }
    if (!ok) return;
    await run("saveDraft", async () => {
      if (mode === "create") creating = true;
      const sent = changes;
      // D6: the new user's screen says who can sign in now, by the name sent and the email as
      // stored; never with the password (C13).
      const name = titleOf(schema!, { ...form!.values, id: "" });
      const state = users && mode === "create" ? (doc: Obj) => ({ invited: { name, email: typeof doc.email === "string" ? doc.email : "" } }) : undefined;
      const extra = users ? accountKeys : undefined;
      // Each save its own: one still held from before is aborted, not lost track of.
      keysCtl?.abort();
      keysCtl = extra && Object.keys(extra).length ? new AbortController() : undefined;
      // The account keys go with this first write only, and again if a stale answer retries it.
      const answer = await saveForm(form!, { slug, id: mode === "edit" ? id : undefined, draft: drafts, global, extra, state, signal: keysCtl?.signal, ...withFile() }).finally(() => {
        if (!gone) creating = false;
        sending = null;
      });
      // Sent: the temporary password goes from memory (D6).
      if (mode !== "edit") return void (changes = {});
      status = t("edit.saved");
      if (users) accountSaved(answer, sent);
      // D7: said where it's seen, and read out.
      if (sent.password) status = notice = t("account.user.passwordSet", { name: heading });
      await saved(answer);
    });
  }

  /** Publish, Update, Publish changes and Publish now: save if dirty, then publish what's
   * stored, then set an unpublish time picked alone. A new document is made first and
   * published before the screen moves to it. True once published. */
  async function onpublish(unpublishAt: string | null): Promise<boolean> {
    if (!begin(false)) return false;
    let done = false;
    await run(publishButton, async () => {
      if (mode === "create") {
        creating = true;
        await saveForm(form!, { slug, draft: drafts, publish: (newId) => publish(form!, { slug, id: newId }), ...withFile() }).finally(() => {
          if (!gone) creating = false;
          sending = null;
        });
        return;
      }
      // Not blind: a pending publish this box can't see would replace this one later.
      await knowSchedule();
      await saveFirst();
      stored = await publish(form!, target);
      diff = { changes: [] };
      [waiting, diffUnknown, done] = [false, false, true];
      status = t("publish.published");
      recount++;
      // The server cancels a pending publish on a manual one (#460); an unpublish time stays.
      if (sched) sched = { ...sched, publishAt: null };
      if (!unpublishAt) return;
      try {
        sched = await putSchedule(target, { unpublishAt });
      } catch (err) {
        if (!lockRefused(err)) problem = { ...errorText(err), text: t("publish.unpublishNotSet") };
      }
    });
    return done;
  }

  async function onunpublish(): Promise<boolean> {
    const pending = sched?.publishAt;
    const ask = pending ? t("publish.confirmUnpublishScheduled", { title: heading, time: zoned(pending) }) : t("publish.confirmUnpublish", { title: heading });
    if (!form || saving || !confirm(ask)) return false;
    reset();
    let done = false;
    await run("unpublish", async () => {
      // Unsaved typing would be replaced by the stored draft the answer carries.
      await saveFirst();
      stored = await unpublish(form!, target);
      diff = null;
      done = true;
      status = t("publish.unpublished");
      recount++;
      // An unpublish may cancel what's scheduled (#460), so what the box shows is read again.
      try {
        sched = await getSchedule(target);
      } catch {
        [sched, schedUnknown] = [null, true];
      }
    });
    return done;
  }

  /** Saves if dirty, then sets the times; true once scheduled. The schedule snapshots the
   * draft, which must pass full validation, as a publish's must. */
  async function onschedule(publishAt: string | null, unpublishAt: string | null): Promise<boolean> {
    if (!begin(false)) return false;
    let done = false;
    await run("schedule", async () => {
      try {
        // Not blind: a time this box can't see would be replaced or cancelled unseen.
        await knowSchedule();
        await saveFirst();
        sched = await putSchedule(target, { publishAt, unpublishAt });
        recount++;
        [waiting, done] = [false, true];
        status = t("publish.scheduled");
      } catch (err) {
        // A time the server refused shows by its input; anything else as a save's would.
        const times = err instanceof ApiError ? err.errors.filter((x) => x.path === "publishAt" || x.path === "unpublishAt") : [];
        if (!times.length) throw err;
        problem = errorText(err);
        scheduleErrors = {
          publishAt: times.filter((x) => x.path === "publishAt").map((x) => x.message),
          unpublishAt: times.filter((x) => x.path === "unpublishAt").map((x) => x.message),
        };
      }
    });
    return done;
  }

  /** Cancels the publish time; an unpublish time set beside it stays. */
  async function oncancelschedule(): Promise<boolean> {
    if (saving) return false;
    reset();
    let done = false;
    await run("schedule", async () => {
      if (sched?.unpublishAt) sched = await putSchedule(target, { publishAt: null });
      else {
        await cancelSchedule(target);
        sched = { publishAt: null, unpublishAt: null };
      }
      [waiting, done] = [false, true];
      status = t("publish.unscheduled");
    });
    return done;
  }

  /** Reads the schedule when the load couldn't; throws, so nothing acts on a guess, if it still can't. */
  async function knowSchedule() {
    if (schedUnknown) [sched, schedUnknown] = [await getSchedule(target), false];
  }

  // The time as the box shows it, for a message.
  const zoned = (iso: string) => zonedTime(iso, browserZone());

  /** Move to Trash (D15): no confirm, as WordPress; the list says so and offers Undo. */
  async function trash() {
    if (!form || !schema || saving) return;
    saving = true;
    problem = undefined;
    try {
      // Set before the chain moves on, so an autosave queued behind it finds the screen leaving.
      await serial(async () => {
        await heldRequest("DELETE", `/api/${slug}/${encodeURIComponent(id)}`, { headers: lockHeaders() });
        leaving = true;
      });
      await goto(listHref(slug), { state: { trashed: { slug, id, title: heading } } });
    } catch (err) {
      if (!lockRefused(err)) problem = errorText(err);
    } finally {
      saving = false;
    }
  }

  /** D8: a user deleted from the box, gone for good; the list says so, with no Undo. */
  async function ondeleted() {
    leaving = true;
    await goto(listHref(slug), { state: { trashed: { slug, id, title: heading } } });
  }

  const editable = $derived(!!form && (mode === "create" || access?.update === true) && !holder);
  // A boolean, so an access reload (D19) that leaves the answer as it was keeps the autosaver.
  // A new user is made with its account keys, which only Create user sends (D6).
  const mayAutosave = $derived(editable && (mode !== "create" || (!upload && !users && session.access?.collections[slug]?.update === true)));
  // On create nothing is stored for a document's own answer to judge, so the collection's says.
  const mayPublish = $derived(mode === "create" ? can(slug, "publish") : access?.publish === true);
  const where = $derived(schema ? publishState(mode === "create" ? null : stored, diff, schema, legacy ? null : sched) : "new");
  // A scheduled document that's live: what its published copy is, beside the pending publish.
  const live = $derived(where === "scheduled" && stored?.status === "published" && !legacy ? (diff?.changes.length ? "changed" : "published") : undefined);
  const publishButton = $derived<Button>(
    where === "published" ? "update" : where === "changed" ? "publishChanges" : where === "scheduled" ? "publishNow" : "publish",
  );
  // An entry an editor couldn't read counts as a change: saving is how it gets named.
  const blocked = $derived(saving || (mode === "edit" && !dirty && !context.invalid.size));

  beforeNavigate((nav) => {
    // The address taking a new document's id isn't leaving it.
    if (nav.shallow) return;
    // Leaving for another screen gives the lock up at once (D9); closing or reloading the tab
    // is pagehide's, and a link back to this same document isn't leaving it.
    const l = lock;
    if (stays(nav) || !l || nav.willUnload || nav.to?.url.pathname === nav.from?.url.pathname) return;
    void l.release();
    // A beforeNavigate after this one may still cancel; the editor stays, so takes it again.
    nav.complete?.catch((e: unknown) => void (e instanceof Error && e.message === "navigation cancelled" && lock === l && retake(l, false)));
  });

  /** Whether leaving waits on what's unsaved: for the autosave, a confirm or the browser's own question. */
  function stays(nav: Parameters<Parameters<typeof beforeNavigate>[0]>[0]): boolean {
    // A tab another account took over can't save anything, so there's nothing to keep.
    // Text an editor can't read counts as a change too, as it does for Save.
    // So does a file picked on create, which only the first save sends.
    if (leaving || !(dirty || context.invalid.size || (mode === "create" && file)) || session.switched) return false;
    // Create moving to the document it made, which gets what was typed on the way.
    if (isCreateRedirect(nav.to?.url)) return false;
    // Closing or reloading the tab: the browser asks, in its own words.
    if (nav.type === "leave") return (nav.cancel(), true);
    const to = nav.to?.url;
    if (saver && to && !context.invalid.size) {
      // What's waiting to autosave goes first (D13 Leaving); the question only if it can't.
      nav.cancel();
      const delta = nav.type === "popstate" ? nav.delta : 0;
      void saver.flush().then(() => {
        if (dirty && !confirm(t("edit.leave"))) return;
        leaving = true;
        if (delta) history.go(delta);
        // eslint-disable-next-line svelte/no-navigation-without-resolve -- where the editor was going, as given
        else void goto(to).finally(() => (leaving = false));
      });
      return true;
    }
    if (confirm(t("edit.leave"))) return false;
    nav.cancel();
    return true;
  }

  /** Takes the lock again for a tab that gave it up but stays: a cancelled leave, a failed
   * sign-out or a page back from the back/forward cache. Someone else holding it now asks as
   * opening does. With `read`, a take that holds reads the document again, as opening does
   * [B8], unless there's typing to keep: then the save's stale check speaks for what changed. */
  function retake(l: Lock, read: boolean) {
    // A tab showing someone else's lock (View only, or taken over) gave nothing up.
    if (holder) return;
    void l.take().then(
      (ev) => {
        if (lock !== l) return;
        if (ev.kind === "locked") void locked(ev);
        else if (ev.kind === "held" && read && !dirty) void reread?.();
      },
      () => void (lock === l && unsure()),
    );
  }
  // A sign-out that failed after giving the lock up takes it again.
  $effect(() => {
    beforeSignOut.retake = () => void (lock && retake(lock, false));
    return () => {
      beforeSignOut.retake = undefined;
    };
  });

  /** Back from the back/forward cache: pagehide gave the lock up, so this tab takes it again. */
  function onpageshow(e: PageTransitionEvent) {
    if (e.persisted && lock) retake(lock, true);
  }

  function onkeydown(e: KeyboardEvent) {
    if (e.key.toLowerCase() !== "s" || !(e.ctrlKey || e.metaKey) || e.altKey || e.shiftKey) return;
    // Not the browser's Save Page, even when there's nothing to save.
    e.preventDefault();
    // A modal open (the delete dialog, the library) owns the screen: a save now could race what
    // it does. Every <dialog> here opens with showModal, and jsdom has no :modal to ask.
    if (document.querySelector("dialog[open]")) return;
    if (editable && !blocked) formEl?.requestSubmit();
  }
</script>

<svelte:document onvisibilitychange={() => lock?.visible(document.visibilityState === "visible")} />
<svelte:window {onkeydown} onpagehide={() => lock?.release(true)} {onpageshow} onclickcapture={(e) => (clicked = e.target instanceof Element ? e.target.closest("button") : null)} />

<svelte:head>
  <!-- Your account's layout titles the page instead. -->
  {#if !accountMode}<title>{schema ? heading || label.singular : denied ? t("nav.users") : t("errors.notFound")} · {t("app.title")}</title>{/if}
</svelte:head>

<!-- Your account's layout holds the page's one main, with its h1 and tabs. -->
<svelte:element this={accountMode ? "div" : "main"} class="doc">
  {#if denied}
    <NoUsers />
  {:else if !schema}
    <svelte:element this={accountMode ? "h2" : "h1"} class="doc-title">{t("errors.notFound")}</svelte:element>
  {:else}
    {#if !global && !accountMode}
      <p class="crumb">
        <a href={listHref(slug)}>{label.plural}</a>
        <span aria-hidden="true">›</span>
        <!-- View where the caller can't change it: known from the collection, else once loaded. -->
        {mode === "create"
          ? addNew
          : !can(slug, "update") || (access && access.update !== true)
            ? t("edit.view", { label: inline })
            : t("edit.heading", { label: inline })}
      </p>
    {/if}
    <div class="head">
      <!-- Under Your account's own h1, the profile's name is the next level down. -->
      <svelte:element this={accountMode ? "h2" : "h1"} class="doc-title" tabindex="-1" bind:this={title}>{heading}</svelte:element>
      {#if global && session.access?.schemas}
        <a class="button" href={builderHref(slug, { tab: "fields" })}>{t("types.editFields")}</a>
      {/if}
      <!-- D5: as the Users list offers it, to whoever may add people. -->
      {#if users && !accountMode && mode === "edit" && session.access?.users && can(slug, "create")}
        <a class="button" href={docHref(slug, "new")}>{addNew}</a>
      {/if}
    </div>
    {#if loadError}<Banner text={loadError.text} requestId={loadError.requestId} />{/if}
    {#if liveCopy}<Banner tone="info" text={t("edit.liveCopy")} />{/if}
    {#if cantCreate}<Banner tone="info" text={t("edit.cantCreate", { label: /^.[a-z]/.test(label.plural) ? label.plural.charAt(0).toLowerCase() + label.plural.slice(1) : label.plural })} />{/if}
    {#if lockError}<Banner text={lockError.text} requestId={lockError.requestId} />{/if}
    <div role="status">{#if lockUnsure}<Banner tone="info" live={false} text={lockUnsure} />{/if}</div>
    {#if heldBy && lockWords && !lockAsk}
      <!-- Its words are said once, in the dialog; the banner only stays to offer Take over. -->
      <Banner tone="info" live={false} text={lockSelf ? t("locks.otherTab") : t("locks.viewing", { name: heldBy.name?.trim() || t("locks.someone") })}>
        <button type="button" onclick={takeOver}>{lockSelf ? t("locks.editHere") : t("locks.takeOver")}</button>
      </Banner>
    {/if}
    {#if taken && TakenBanner}
      <TakenBanner
        by={taken.by}
        since={zoned(savedAt)}
        mode={taken.mode}
        onretake={takeOver}
        changes={() => (form && schema && changedText ? changedText(form, schema.fields) : "")}
      />
    {/if}
    {#if notice}<Banner tone="info" live={false} text={notice} />{/if}
    <div role="status">{#if said}<Banner tone="info" live={false} text={said} />{/if}</div>
    {#if form}
      {#if failures.length}<ErrorSummary items={failures} onreveal={reveal} bind:element={summary} />{/if}
      <form onsubmit={save} novalidate bind:this={formEl}>
        <div class="doc-columns">
          <div>
            <!-- A reload makes a new form: its editors start afresh, rather than keep what the
                 old rows had at the same places. A save keeps the form, and the editors. -->
            {#key form}
              {#if url}
                <Fields fields={columns.main.slice(0, titleAt)} path="" bind:value={form.values} />
                <Permalink
                  fields={[...schema.fields, ...(entry?.dataOnly ?? [])]}
                  {url}
                  values={form.values}
                  {mode}
                  onedit={slugEditable ? () => reveal(slugName!) : undefined}
                />
                <Fields fields={columns.main.slice(titleAt)} path="" bind:value={form.values} />
              {:else}
                <Fields fields={columns.main} path="" bind:value={form.values} />
              {/if}
            {/key}
          </div>
          <!-- After the fields, and the publish box after the sidebar fields, so Tab reaches Save
               last; shown on top. Sticky, so Save stays in reach on a long form, and a message
               a field draws can't move it. -->
          <div class="doc-side">
            {#if filePanel}
              <FilePanel
                {schema}
                doc={form.baseline}
                {mode}
                readOnly={!editable}
                bind:file
                {sending}
                errors={fieldErrors.get("file") ?? []}
                onreplace={mode === "edit" ? onreplace : undefined}
                onedit={mode === "edit" ? onedit : undefined}
              />
            {/if}
            {#key form}
              {#each columns.sidebar as f, i (i)}
                <!-- A box per field; the editor's own label, legend or button titles it. Hidden
                     in place, as Fields hides one, so a hidden field leaves no empty box. -->
                {#if conditionHolds(f, [], form.values)}
                  <section class="sidebox">
                    <Fields fields={[f]} path="" bind:value={form.values} />
                  </section>
                {/if}
              {/each}
            {/key}
            {#if users}
              {#if AccountBox}
                <AccountBox
                  bind:this={accountBox}
                  self={own}
                  name={heading}
                  {loaded}
                  {roles}
                  readOnly={!editable}
                  {saving}
                  disabled={blocked}
                  {status}
                  errors={fieldErrors}
                  onedit={(key) => {
                    fieldErrors.delete(key);
                    // Another address isn't the one a lost create may have added.
                    if (key === "email") lost = false;
                  }}
                  problem={failures.length ? undefined : problem}
                  bind:changes
                  deletable={mode === "edit" && access?.delete === true ? { id, ondeleted } : undefined}
                />
              {:else if boxError}
                <Banner text={boxError.text} requestId={boxError.requestId}>
                  <!-- A reload asks first while anything is unsaved (the leave guard). -->
                  {#if boxFailures > 1}
                    <button type="button" onclick={() => location.reload()}>{t("session.reload")}</button>
                  {:else}
                    <button type="button" onclick={loadBox}>{t("errors.retry")}</button>
                  {/if}
                </Banner>
              {/if}
            {:else}
              <PublishBox
                {mode}
                label={global ? label.singular : inline}
                {global}
                readOnly={lockLine || !editable}
                {saving}
                disabled={blocked}
                {status}
                updatedAt={form.updatedAt}
                problem={failures.length ? undefined : problem}
                mayTrash={!global && access?.delete === true}
                ontrash={trash}
                revisions={countable && revisions !== 0 ? { count: revisions, href: global ? historyHref(slug) : historyHref(slug, id) } : undefined}
                drafts={drafts
                  ? {
                      state: where,
                      mayPublish,
                      schedule: legacy ? null : sched,
                      noSchedule: legacy,
                      waiting,
                      live,
                      unknown: !legacy && schedUnknown,
                      auto: interval ? (held ? { kind: "held" } : auto) : undefined,
                      onretry: () => void saver?.flush(),
                      diffUnknown,
                      busy,
                      scheduleErrors,
                      onpublish,
                      onunpublish,
                      onschedule,
                      oncancelschedule,
                    }
                  : undefined}
              />
            {/if}
            {#if docId || apiUrl}<DocFooter id={docId} {apiUrl} />{/if}
          </div>
        </div>
      </form>
      {#if staleAsk}<StaleDialog
          label={inline}
          theirs={staleAsk.changed.theirs}
          both={staleAsk.changed.both}
          publishing={staleAsk.publishing}
          returnTo={staleAsk.returnTo}
          onchoose={choose}
        />{/if}
      {#if lockAsk && LockedDialog}<LockedDialog
          by={lockAsk.by}
          lastActive={lockAsk.lastActive}
          self={lockAsk.self}
          label={global ? label.singular : inline}
          {global}
          onback={() => goto(global ? resolve("/") : listHref(slug))}
          onview={viewOnly}
          ontake={takeOver}
        />{/if}
    {/if}
  {/if}
</svelte:element>

<style>
  .head {
    display: flex;
    flex-wrap: wrap;
    gap: 0.75rem;
    align-items: center;
    margin: 0 0 1.5rem;
  }
  .head .button {
    display: inline-flex;
    align-items: center;
    box-sizing: border-box;
    text-decoration: none;
  }
</style>
