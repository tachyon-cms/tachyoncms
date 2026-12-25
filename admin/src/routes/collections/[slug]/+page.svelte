<script lang="ts">
  import { tick, untrack } from "svelte";
  import { SvelteMap } from "svelte/reactivity";
  import { goto } from "$app/navigation";
  import { page } from "$app/state";
  import { request } from "#lib/api/client.ts";
  import { ApiError } from "#lib/api/errors.ts";
  import type { LinkCache } from "#lib/form/values.ts";
  import { encodeQuery, type Where } from "#lib/api/where.ts";
  import { t } from "#lib/i18n/t.ts";
  import BulkBar from "#lib/list/BulkBar.svelte";
  import { allMatching, refusalText, trashOne, undoChange, type Item, type Outcome } from "#lib/list/bulk.ts";
  import Cell from "#lib/list/Cell.svelte";
  import Filter from "#lib/list/Filter.svelte";
  import { afterRefusal, describe, filterableFields, fromWhere, toWhere, type Row } from "#lib/list/filters.ts";
  import { BUILT_INS, columnsFor, fieldOf, scheduledColumns, sortable } from "#lib/list/columns.ts";
  import Folders from "#lib/list/Folders.svelte";
  import { conditional, may, pickable, rowAccess } from "#lib/list/access.ts";
  import type { DocAccess } from "#lib/edit/save.ts";
  import { FOLDERS, folderWhere, limited, newOnes, subfolderWhere, type Crumb } from "#lib/list/folders.ts";
  import { countKey, defaultSort, foldersOn, forSchema, searches, listPath, listQuery, listState, listUrl, pageSizes, searchFields, STATUSES, type ListState } from "#lib/list/query.ts";
  import Library from "#lib/media/Library.svelte";
  import { processing, uploadOf } from "#lib/media/upload.ts";
  import Uploads from "#lib/media/Uploads.svelte";
  import { accountHref, builderHref, docHref, listHref, rolesHref, trashedHref } from "#lib/nav.ts";
  import { fieldLabel, labelOf } from "#lib/schema/labels.ts";
  import { titleField, titleOf } from "#lib/schema/title.ts";
  import DeleteUser from "#lib/users/DeleteUser.svelte";
  import NoUsers from "#lib/users/NoUsers.svelte";
  import type { Role } from "#lib/users/roles.ts";
  import { isSelf, isUsers, usersColumns, usersText, usersTitle } from "#lib/users/users.ts";
  import { can, errorText, fieldAccess, session, type Problem } from "#lib/session.svelte.ts";
  import Banner from "#lib/ui/Banner.svelte";
  import Icon from "#lib/ui/icons/Icon.svelte";
  import Pager from "#lib/ui/Pager.svelte";
  import Skeleton from "#lib/ui/Skeleton.svelte";
  import Table, { type Column } from "#lib/ui/Table.svelte";
  import { ago } from "#lib/i18n/ago.ts";
  import { zonedTime } from "#lib/edit/state.ts";
  import { browserZone } from "#lib/fields/dates.ts";
  import { mayTrash as seesTrash, trashCount } from "#lib/trash/link.ts";
  import type TrashActions from "#lib/trash/TrashActions.svelte";
  import type RestoreProblem from "#lib/trash/RestoreProblem.svelte";
  import type { Refusal } from "#lib/trash/RestoreProblem.svelte";
  import Confirm from "#lib/users/Confirm.svelte";
  import { lockSeconds, type Holder } from "#lib/locks/lock.ts";
  import { locksText } from "#lib/locks/text.ts";

  type Doc = { id: string } & Record<string, unknown>;
  // `held`: who holds a live lock on each row, as `GET /api/{slug}/locks` says (D10).
  type Held = Record<string, { lockedBy: Holder }>;
  type Answer = { docs: Doc[]; totalDocs: number; hasNextPage: boolean; own?: Map<string, DocAccess>; held?: Held };
  type Sub = Crumb & { count?: number };
  // The row under the folders that loads the next lot of them.
  const MORE = { id: "folders-more" };
  // As many as the API gives at once.
  const FOLDER_PAGE = 100;

  const builtIn: Record<string, string> = {
    id: t("list.column.id"),
    createdAt: t("list.column.createdAt"),
    updatedAt: t("list.column.updatedAt"),
    filename: t("list.column.filename"),
    status: t("list.column.status"),
    "_scheduled.publishAt": t("list.column.publishes"),
    "_scheduled.unpublishAt": t("list.column.unpublishes"),
  };
  const tabNames: Record<string, string> = {
    all: t("list.tab.all"),
    published: t("list.tab.published"),
    draft: t("list.tab.draft"),
    scheduled: t("list.tab.scheduled"),
    trash: t("list.tab.trash"),
  };
  const tabs = ["all", ...STATUSES] as const;
  const numbers = new Intl.NumberFormat("en");
  const inWords = new Intl.ListFormat("en", { type: "conjunction" });

  const slug = $derived(page.params.slug ?? "");
  const users = $derived(isUsers(slug));
  // The D2 gate, a permission gate outside D3's U table: without the users ability the users
  // list says so, and with no schema nothing below asks the server for anything.
  const denied = $derived(users && !session.access?.users);
  // Hidden collections still open by address; globals, blocks and unknown slugs don't.
  const listed = $derived(
    denied
      ? undefined
      : session.schemas.find((e) => e.schema.slug === slug && (e.schema.kind ?? "collection") === "collection" && can(slug, "read"))
      ?.schema,
  );
  // U3: users are named by `admin.useAsTitle`, else `name`; set here, the columns, search and row titles all follow.
  const schema = $derived(users && listed ? { ...listed, admin: { ...listed.admin, useAsTitle: usersTitle(listed) } } : listed);
  // Built-ins are on every document; a field shows only when the caller may read it, and
  // `folder` only to someone who can read folders too, as they browse by it.
  // `deletedAt` is on every trashed document, and sorts only in the Trash (P23).
  const readable = (name: string) =>
    BUILT_INS.includes(name) ||
    name === "deletedAt" || (fieldAccess(slug, name.split(".")[0]).read && (name !== "folder" || can(FOLDERS, "read")));
  const label = $derived(schema ? labelOf(schema) : { singular: "", plural: "" });
  // In a sentence: "No articles yet", but "No FAQs yet".
  const sentence = (s: string) => (/^.[a-z]/.test(s) ? s.charAt(0).toLowerCase() + s.slice(1) : s);
  const inline = $derived(sentence(label.plural));
  const readDrafts = $derived(!!schema?.versions?.drafts && can(slug, "readDrafts"));
  // What the address asks for, less what this collection can't take (a page size it doesn't
  // offer, a sort it can't do, a tab where there are no drafts).
  // D2: who sees the Trash, as the server decides who may use it.
  const trashTab = $derived(!!schema && seesTrash(slug, schema));
  const list = $derived(schema ? forSchema(schema, listState(page.url), readDrafts, readable, trashTab) : listState(page.url));
  const inTrash = $derived(list.status === "trash");
  // The Trash's calls, row actions and text, loaded the first time its tab opens.
  let trashKit = $state<{ calls: typeof import("#lib/trash/trash.ts"); Actions: typeof TrashActions }>();
  // Bumped by Try again, so a failed load of them is tried again too.
  let kitTries = $state(0);
  $effect(() => {
    void kitTries;
    if (!inTrash || untrack(() => trashKit)) return;
    Promise.all([import("#lib/trash/trash.ts"), import("#lib/trash/TrashActions.svelte")])
      .then(([calls, a]) => (trashKit = { calls, Actions: a.default }))
      .catch((e: unknown) => {
        fail(e);
        loadFailed = true;
      });
  });
  // The list (or the Trash's code) failed to load, so Try again can help; a refused action can't.
  let loadFailed = $state(false);
  const retry = () => {
    loadFailed = false;
    kitTries++;
    recount();
  };
  const title = $derived(schema && titleField(schema));
  // U2: email and role come with every row the server lists; they aren't fields, so neither sorts nor filters.
  const account = (c: string) => users && (c === "email" || c === "role");
  // The Trash shows when each went in place of a status (D8).
  const shownColumns = $derived(
    schema
      ? [
          ...(users ? usersColumns(columnsFor(schema), title!) : columnsFor(schema)).filter((c) => (account(c) || readable(c)) && !(inTrash && c === "status")),
          ...(inTrash ? ["deletedAt"] : []),
        ]
      : [],
  );
  // The Scheduled tab says when each goes live, and comes down, just after the title (D11).
  const columns = $derived.by(() => {
    if (list.status !== "scheduled") return shownColumns;
    const at = title && shownColumns.includes(title) ? shownColumns.indexOf(title) + 1 : 1;
    return [...shownColumns.slice(0, at), ...scheduledColumns(rows?.docs ?? []), ...shownColumns.slice(at)];
  });
  // The title links to the edit screen; without a title column, the first column does.
  const linkColumn = $derived(title && columns.includes(title) ? title : columns[0]);
  const searchable = $derived(schema ? searchFields(schema).filter(readable) : []);
  const sizes = $derived(schema ? pageSizes(schema) : { limits: [], defaultLimit: 10 });
  const filtered = $derived(!!(list.search || list.where || (list.status && !inTrash)));
  const filterFields = $derived(schema ? filterableFields(schema, readable) : []);
  const applied = $derived(fromWhere(list.where, filterFields).rows);
  // The titles of linked documents, shared by the chips and the filter pickers.
  const links: LinkCache = new SvelteMap();
  const fieldNamed = (name: string) => filterFields.find((f) => f.name === name)!;
  // Where the list went from an address whose filters couldn't all be used (a field gone or
  // unreadable, a bad value, or one the server refused); the note stays while the list does.
  let droppedAt = $state<string>();
  $effect(() => {
    if (!schema) return;
    const raw = page.url.searchParams.get("where");
    const asked = listState(page.url).where;
    if (!raw || (asked && !fromWhere(asked, filterFields).dropped)) return;
    untrack(() => dropFilters({ page: 1 }));
  });
  function dropFilters(s: Partial<ListState>) {
    droppedAt = go(s);
    void goto(go(s), { replace: true, reset: false });
  }
  const mayCreate = $derived(can(slug, "create"));
  const addNew = $derived(users ? t("edit.addUser") : t("dashboard.addNew"));
  const mayTrash = $derived(can(slug, "delete"));
  // The Trash lists every trashed document, wherever it was filed.
  const browsing = $derived(!!schema && !inTrash && foldersOn(schema, readable));
  // A folder is a document of `folders`, and filing into it changes this collection's.
  const mayFolder = $derived(can(FOLDERS, "create") && can(slug, "update"));
  // The bulk actions the caller may take here (D16); with none, no checkboxes.
  const mayPublish = $derived(!!schema?.versions?.drafts && can(slug, "publish"));
  // In the Trash only Restore and Delete permanently, which every trash route allows with `delete`.
  const bulk = $derived({
    trash: !inTrash && mayTrash,
    publish: !inTrash && mayPublish,
    unpublish: !inTrash && mayPublish,
    move: !inTrash && browsing && can(slug, "update") && fieldAccess(slug, "folder").update,
    restore: inTrash && mayTrash,
    purge: inTrash && mayTrash,
  });
  const selectable = $derived(Object.values(bulk).some(Boolean));
  // What's picked, by ID with its title for the summary; or, with `matching`, every
  // document the list matches.
  const picks = new SvelteMap<string, string>();
  let matching = $state(false);
  // A bulk action ran here: its bar stays for the summary, even once the list is empty.
  let acted = $state(false);
  // Another page, search, filter, tab or folder starts the selection again.
  $effect(() => {
    void `${slug}${page.url.search}`;
    untrack(() => {
      picks.clear();
      matching = false;
      acted = false;
      // A Back past an open delete dialog: it asked about another list's people.
      answered();
    });
  });

  // An upload collection opens as the media library (D18): a grid by default, or the list.
  const upload = $derived(schema && uploadOf(schema));
  const viewKey = $derived(`tachyon.media.view.${slug}`);
  let view = $state<"grid" | "list">("grid");
  // Remembered per collection, as a convenience only: storage can be off or full.
  $effect(() => {
    try {
      view = localStorage.getItem(viewKey) === "list" ? "list" : "grid";
    } catch {
      view = "grid";
    }
  });
  function show(v: "grid" | "list") {
    view = v;
    try {
      localStorage.setItem(viewKey, v);
    } catch {
      // Not remembered, then.
    }
  }
  let uploader = $state<Uploads>();
  // New files go into the folder being viewed, when the caller may file them.
  const uploadFolder = $derived(browsing && list.folder && fieldAccess(slug, "folder").create ? list.folder : undefined);
  // Inside a folder they can't file into, files land at the top: the zone says so.
  const uploadNote = $derived(
    browsing && list.folder && !uploadFolder ? t("media.notHere", { label: t("list.folders.all", { label: inline }) }) : undefined,
  );
  // Re-reads while a file's sizes are still being made, a few times, so its thumbnail
  // arrives without a reload; the size job usually beats the `?wait=true` answer anyway.
  let polls = $state(0);
  // Another page, search or folder starts the count again.
  $effect(() => {
    void `${slug}${page.url.search}`;
    polls = 0;
  });
  $effect(() => {
    if (!upload || !rows?.docs.some((d) => processing(d, upload)) || polls >= 15) return;
    const timer = setTimeout(() => {
      polls++;
      changed++;
    }, 2000);
    return () => clearTimeout(timer);
  });

  // A search or a filter looks in every folder, so no folder rows show with one.
  const searching = $derived(!!schema && searches(schema, list, readable));
  // The folder whose breadcrumb has loaded: until then a folder in the address shows
  // nothing, so one that isn't there and one the caller can't read look alike.
  let found = $state<string>();
  const ready = $derived(!list.folder || found === list.folder);

  // U2-U4: role names and who is in reach, from the roles read once each time the users list
  // opens. roles.ts loads only here, so no other list carries it (C12).
  let staff = $state<{ name: (role: unknown) => string; outOfReach: (role: unknown) => boolean; onlyAdmin: boolean }>();
  // Each answer is tagged with its collection, so another collection's rows never show
  // while this one's load.
  // `key` is the query it answers, so a re-read of the same list can be told from another list.
  let answer = $state<Answer & { slug: string; key: string }>();
  // Users rows wait for their text and roles (C11), so a row never shows a role it can't name.
  // Trash rows wait for the Trash's text, as users rows wait for theirs.
  const rows = $derived(answer?.slug === slug && ready && (!users || staff) && (!inTrash || trashKit) ? answer : undefined);
  let counts = $state<Record<string, number>>({});
  // Bumped when a folder is made here, so the folders are read again.
  let madeFolder = $state(0);
  // The folder rows depend on these alone, so paging, sorting and the rows' own reloads
  // don't read the folders again.
  const parent = $derived(list.folder ?? null);
  const status = $derived(list.status);
  const wantFolders = $derived(browsing && list.page === 1 && !searching);
  const folderKey = $derived(`${slug}/${parent ?? ""}/${status ?? ""}/${madeFolder}`);
  // The folders in the one being viewed, tagged with what they were read for.
  let subs = $state<{ at: string; folders: Sub[]; total: number; page: number }>();
  const subsReady = $derived(!wantFolders || subs?.at === folderKey);
  const shown = $derived(wantFolders && subs?.at === folderKey ? subs.folders : []);
  const moreFolders = $derived(shown.length && subs ? subs.total - shown.length : 0);
  let folderCtl: AbortController | undefined;
  // "Show more" on its way, so a second click doesn't read the same page again.
  let loadingMore = $state(false);
  // Where the list went from an address naming a folder that isn't there, or that the
  // caller can't read; the notice stays only while the list stays there.
  let missing = $state<string>();
  let error = $state<Problem>();
  // `deleted`: a user, gone for good (D8), so no Undo.
  let trashed = $state<{ slug: string; id: string; title: string; restored?: boolean; deleted?: boolean }>();
  // One trashed from its edit screen arrives with the navigation here. Read once, then taken
  // off the history entry, so Back to it later doesn't offer the Undo again.
  $effect(() => {
    const from = page.state.trashed;
    if (!from) return;
    // Users have no Trash (D8), so an entry that says otherwise never offers Undo.
    trashed = { ...from, deleted: users };
    // Same address, so `resolve` has nothing to add.
    // eslint-disable-next-line svelte/no-navigation-without-resolve
    void goto(page.url.href, { shallow: true, replace: true, state: {} });
  });
  // Bumped after a trash or an undo, so the rows and counts are read again.
  let changed = $state(0);
  // The last total read, and the matches it counts: another page or order of them reuses it
  // rather than counting again. Not state, so setting it reads nothing again.
  let total: { slug: string; key: string; n: number } | undefined;
  /** After the caller's own change, which can change the total: count again. */
  const recount = () => {
    total = undefined;
    changed++;
  };
  // A trash or an undo on its way, so neither is sent twice.
  let busy = $state(false);
  let heading = $state<HTMLElement>();
  let searchBox = $state<HTMLInputElement>();
  // Back, Clear and a tab put the box's text back in step with the address: any navigation
  // does, and only that, so a role change that re-derives `list` (D19) leaves typing alone.
  $effect(() => {
    void page.url.href;
    if (searchBox) searchBox.value = untrack(() => list.search);
  });

  const go = (s: Partial<ListState>) => listHref(slug, listUrl({ ...list, ...s }));
  // Another set of filters starts again from the first page.
  const applyFilters = (rows: Row[]) => goto(go({ where: toWhere(rows), page: 1 }), { reset: false });

  // D10: the locks are read with each page only where the server answers them [B1, B3]; a
  // trashed document has no lock.
  const locking = $derived(!!schema && !users && !inTrash && lockSeconds(schema) !== null && can(slug, "update"));
  const heldBy = async (from: string, signal: AbortSignal) => {
    await locksText();
    return (await request<{ locks: Held }>("GET", `/api/${from}/locks`, { signal })).locks;
  };
  /** "{name} is editing" when someone else holds `doc`'s lock: your own locks show nothing. */
  const marker = (doc: Doc) => {
    const by = rows?.held?.[doc.id]?.lockedBy;
    return by && by.id !== session.me?.id ? t("locks.marker", { name: by.name?.trim() || t("locks.someone") }) : undefined;
  };

  const fail = (e: unknown) => {
    if (e instanceof DOMException && e.name === "AbortError") return;
    // A changed content model has its own banner, with the reload that fixes it.
    if (!session.modelChanged) error = errorText(e);
  };

  $effect(() => {
    void changed;
    if (!schema) return;
    const ctl = new AbortController();
    const known = total?.slug === slug ? total : undefined;
    const query = listQuery(schema, list, readDrafts, readable, known?.key);
    const [at, from, filters, locks] = [list.page, slug, applied, locking];
    // Without `count`: a re-read that reuses the total is still the same list.
    const key = `${slug}?${encodeQuery({ ...query, count: undefined })}`;
    error = undefined;
    loadFailed = false;
    loading = key;
    // The server's own filter is all a trashed row's actions need (every trash route takes `delete`).
    const answers = list.status === "trash" ? () => Promise.resolve(new Map<string, DocAccess>()) : rowAccess;
    request<Answer>("GET", listPath(slug, list), { query, signal: ctl.signal })
      .finally(() => {
        if (!ctl.signal.aborted) loading = undefined;
      })
      .then((a) => {
        if (query.count) total = { slug: from, key: countKey({ ...query, status: list.status }), n: a.totalDocs };
        else if (known) {
          // A total the page doesn't fit (rows added or gone meanwhile, an empty page past
          // the end) is out of date: count again.
          const before = (at - 1) * query.limit!;
          if (a.hasNextPage ? known.n <= before + a.docs.length : known.n !== before + a.docs.length) return recount();
          a.totalDocs = known.n;
        }
        const again = answer?.slug === from;
        // The rows show at once. Until their own answers come, a re-read keeps the last ones
        // for the rows they cover (so their picks stay), and any other row is read-only.
        answer = { ...a, own: again ? answer?.own : undefined, held: again && locks ? answer?.held : undefined, slug: from, key };
        // A failed read leaves the rows unmarked, taking down what an earlier read marked.
        if (locks)
          heldBy(from, ctl.signal)
            .then((held) => {
              if (!ctl.signal.aborted && answer) answer = { ...answer, held };
            })
            .catch(() => {
              if (!ctl.signal.aborted && answer?.held) answer = { ...answer, held: undefined };
            });
        answers(from, a.docs, ctl.signal)
          .then((own) => {
            if (!ctl.signal.aborted && answer) answer = { ...answer, own };
          })
          .catch((e: unknown) => {
            if (ctl.signal.aborted || !answer) return;
            answer = { ...answer, own: new Map() };
            fail(e);
          });
        // A link that held focus can go with the reload (Next onto the last page, Clear);
        // focus then lands on the heading rather than the whole page (WCAG 2.4.3).
        if (again) void tick().then(() => document.activeElement === document.body && heading?.focus({ preventScroll: true }));
        // Past the last page (its last row trashed, say): go to the last one there is.
        const last = Math.ceil(a.totalDocs / query.limit!);
        if (!a.docs.length && last && at > last) void goto(go({ page: last }), { replaceState: true });
      })
      .catch((e: unknown) => {
        // The server refused a filter (a field changed since the schema was read, say): the
        // list goes on without it, and says so. Any other refusal shows as it is.
        const left = filters.length && e instanceof ApiError && e.status === 400 ? afterRefusal(e.detail, filters) : null;
        if (left) dropFilters({ where: toWhere(left), page: 1 });
        else {
          fail(e);
          loadFailed = true;
        }
      });
    return () => ctl.abort();
  });

  const usersOpen = $derived(users && !!schema);
  $effect(() => {
    staff = undefined;
    if (!usersOpen) return;
    const ctl = new AbortController();
    // Only these three, so the chunk carries no more of roles.ts than the list uses.
    Promise.all([usersText(), import("#lib/users/roles.ts").then(({ listRoles, inReach, adminCount }) => ({ listRoles, inReach, adminCount }))])
      .then(async ([, r]) => {
        // Without the roles, the server's slugs show and reach is left to the server's refusals.
        const roles = await r.listRoles(ctl.signal).catch((e: unknown) => (fail(e), [] as Role[]));
        if (ctl.signal.aborted) return;
        const of = (role: unknown) => roles.find((x) => x.slug === role);
        staff = {
          name: (role) => of(role)?.name ?? String(role ?? ""),
          outOfReach: (role) => !!session.me?.abilities && !r.inReach({ role: session.me.role, abilities: session.me.abilities }, of(role)),
          onlyAdmin: r.adminCount(roles) === 1,
        };
      })
      .catch(fail);
    return () => ctl.abort();
  });
  // U4: rows with no checkbox and no Delete: your own, one out of reach, and the only Admin's.
  const locked = (doc: Doc) =>
    !!staff && users && (isSelf(doc.id) || staff.outOfReach(doc.role) || (staff.onlyAdmin && doc.role === "admin"));
  // Your own row edits on Your account (U4, U6); one out of reach is View.
  const own = (doc: Doc) => users && isSelf(doc.id);
  const hrefOf = (doc: Doc) => (own(doc) ? accountHref() : docHref(slug, doc.id));
  const edits = (doc: Doc) => own(doc) || (may(slug, "update", rows?.own, doc.id) && !(users && staff?.outOfReach(doc.role)));

  // The query being read. While it's another list's, the rows still showing are the last
  // one's, so they can't be picked; a re-read of the same list (a file's sizes) leaves them live.
  let loading = $state<string>();
  const switching = $derived(loading !== undefined && loading !== answer?.key);
  // The rows that can be picked: one no bulk action on offer may touch has no checkbox.
  // The Trash lists only what the caller may restore and delete, so each of its rows can be.
  const picksRow = (doc: Doc) => (inTrash ? selectable : pickable(slug, bulk, rows?.own, doc.id)) && !locked(doc);
  const onPage = $derived((rows?.docs ?? []).filter(picksRow));
  // Picks are of the rows shown; a reload that drops one drops its pick (all matching aside).
  $effect(() => {
    const ids = new Set(onPage.map((d) => d.id));
    untrack(() => {
      if (matching) return;
      for (const id of [...picks.keys()]) if (!ids.has(id)) picks.delete(id);
    });
  });
  const pageFull = $derived(onPage.length > 0 && onPage.every((d) => picks.has(d.id)));
  const pagePartial = $derived(!pageFull && onPage.some((d) => picks.has(d.id)));

  /** A checkbox's change, or, while another list loads, its undoing: `aria-disabled` keeps
   * it focusable, so focus isn't lost to the switch. */
  function toggled(e: Event & { currentTarget: HTMLInputElement }, then: (on: boolean) => void, partial?: boolean) {
    if (switching) undoChange(e.currentTarget, partial);
    else then(e.currentTarget.checked);
  }

  function pick(doc: Doc, on: boolean) {
    if (on) picks.set(doc.id, schema ? titleOf(schema, doc) : doc.id);
    else {
      picks.delete(doc.id);
      matching = false;
    }
  }

  function pickPage(on: boolean) {
    for (const d of onPage) pick(d, on);
  }

  /** The documents a bulk action works on: those picked, or every match read afresh. */
  async function chosen(signal: AbortSignal): Promise<Item[] | "too-many"> {
    if (!matching || !schema) return [...picks].map(([id, title]) => ({ id, title }));
    const root = title?.split(".")[0];
    const select = { id: true, ...(root && readable(root) ? { [root]: true } : {}), ...(upload ? { filename: true } : {}) };
    const docs = await allMatching(listPath(slug, list), { ...listQuery(schema, list, readDrafts, readable), select }, undefined, signal);
    // Users rows come with their role, so a locked one is left out here too (U4).
    return docs === "too-many" ? docs : docs.filter((d) => !locked(d)).map((d) => ({ id: d.id, title: titleOf(schema, d) }));
  }

  /** Reads page `p` of the folders in `parent` (for the key `at`), then each one's count, a
   * few at a time: its documents (on the status tab, if any) and its folders. */
  function loadFolders(at: string, p: number, ctl: AbortController) {
    const [from, inside, tab, draft] = [slug, parent, status, readDrafts || undefined];
    const total = (path: string, where: Where, d?: boolean) =>
      request<{ totalDocs: number }>("GET", path, { query: { limit: 1, count: true, draft: d, where, select: { id: true } }, signal: ctl.signal }).then(
        (a) => a.totalDocs,
      );
    request<{ docs: Crumb[]; totalDocs: number }>("GET", `/api/${FOLDERS}`, {
      query: { where: subfolderWhere(from, inside), sort: "name", page: p, limit: FOLDER_PAGE, count: true, select: { name: true } },
      signal: ctl.signal,
    })
      .then((a) => {
        loadingMore = false;
        let fresh: Sub[] = a.docs.map((f) => ({ id: f.id, name: f.name }));
        if (p === 1 || subs?.at !== at) subs = { at, folders: fresh, total: a.totalDocs, page: p };
        else {
          // Folders made or removed meanwhile shift the pages, so one can come round again.
          fresh = newOnes(subs.folders, fresh);
          subs = { ...subs, folders: [...subs.folders, ...fresh], total: a.totalDocs, page: p };
        }
        // The rows show at once; their counts fill in after.
        const added = subs.folders.slice(subs.folders.length - fresh.length);
        return limited(added, 6, async (f) => {
          const where = tab ? { and: [folderWhere(f.id), { _status: { equals: tab } }] } : folderWhere(f.id);
          const [docs, folders] = await Promise.all([total(`/api/${from}`, where, draft), total(`/api/${FOLDERS}`, subfolderWhere(from, f.id))]);
          f.count = docs + folders;
        });
      })
      .catch((e: unknown) => {
        loadingMore = false;
        fail(e);
      });
  }

  $effect(() => {
    if (!wantFolders) return;
    const at = folderKey;
    // A fresh one each time, so "Show more" works after coming back too.
    const ctl = (folderCtl = new AbortController());
    // Back on the first page with every count in: nothing to read again.
    if (!untrack(() => subs?.at === at && subs.folders.every((f) => f.count !== undefined))) untrack(() => loadFolders(at, 1, ctl));
    return () => ctl.abort();
  });

  function moreOfThem() {
    if (!subs || !folderCtl || folderCtl.signal.aborted || loadingMore) return;
    loadingMore = true;
    loadFolders(subs.at, subs.page + 1, folderCtl);
  }

  // The tabs count the whole collection, as WordPress's do, not what the search finds.
  $effect(() => {
    void changed;
    if (!schema || !(readDrafts || trashTab)) return;
    const ctl = new AbortController();
    counts = {};
    // Without drafts there's only All beside the Trash (D2).
    for (const s of readDrafts ? tabs : (["all"] as const)) {
      const where = s === "all" ? undefined : { _status: { equals: s } };
      request<{ totalDocs: number }>("GET", `/api/${slug}`, {
        query: { limit: 1, count: true, draft: readDrafts || undefined, where, select: { id: true } },
        signal: ctl.signal,
      })
        .then((a) => (counts[s] = a.totalDocs))
        .catch(fail);
    }
    if (trashTab)
      trashCount(slug, ctl.signal)
        .then((n) => (counts.trash = n))
        .catch(fail);
    return () => ctl.abort();
  });
  // The status links: with drafts, every tab and the Trash last; without, All and the Trash
  // only while it holds something (or is open, so there's a way back).
  const statusLinks = $derived<string[]>(
    readDrafts ? [...tabs, ...(trashTab ? ["trash"] : [])] : trashTab && (counts.trash || inTrash) ? ["all", "trash"] : [],
  );

  function header(c: string): Column {
    const field = schema && fieldOf(schema, c);
    const text = c === "deletedAt" ? t("trash.column.deleted") : c === "email" && users ? t("users.column.email") : c === "role" && users ? t("users.column.role") : field ? fieldLabel(field) : (builtIn[c] ?? c);
    // Publishes sorts by the server's own `_publishAt` (S27).
    const by = c === "_scheduled.publishAt" ? "_publishAt" : c;
    if (!schema || account(c) || !sortable(schema, by, list.status)) return { key: c, label: text };
    const now = list.sort ?? defaultSort(list.status);
    const sort = now === by ? "ascending" : now === `-${by}` ? "descending" : undefined;
    return { key: c, label: text, sort, href: go({ sort: sort === "ascending" ? `-${by}` : by, page: 1 }) };
  }

  function search(e: SubmitEvent) {
    e.preventDefault();
    const q = String(new FormData(e.currentTarget as HTMLFormElement).get("search") ?? "").trim();
    void goto(go({ search: q, page: 1 }), { reset: false });
  }

  async function trash(doc: Doc) {
    if (busy) return;
    busy = true;
    error = undefined;
    loadFailed = false;
    // One banner at a time: a Trash's report beside a new trash would contradict it.
    back = report = undefined;
    try {
      await trashOne(slug, doc.id);
      trashed = { slug, id: doc.id, title: schema ? titleOf(schema, doc) : doc.id };
      recount();
    } catch (e) {
      fail(e);
      // A 423 reads as the bulk summary does: "Ana is editing it." (fail() may have set the error.)
      const shown = error as Problem | undefined;
      if (shown) error = { ...shown, text: refusalText(e) };
    } finally {
      busy = false;
    }
  }

  // D8: the users being asked about, and who hears the answer (nothing on Cancel).
  let deleting = $state<{ users: { id: string; name: string; email: string }[]; opener?: HTMLElement; then: (out?: Outcome) => void }>();
  const ask = (items: Item[], opener?: HTMLElement) =>
    new Promise<Outcome | undefined>((then) => {
      const email = (id: string) => String(rows?.docs.find((d) => d.id === id)?.email ?? "");
      deleting = { users: items.map((i) => ({ id: i.id, name: i.title, email: email(i.id) })), opener, then };
    });
  const answered = (out?: Outcome) => {
    deleting?.then(out);
    deleting = undefined;
  };

  async function remove(doc: Doc, opener: HTMLElement) {
    error = undefined;
    loadFailed = false;
    const gone = (await ask([{ id: doc.id, title: titleOf(schema!, doc) }], opener))?.done[0];
    if (!gone) return;
    trashed = { slug, ...gone, deleted: true };
    recount();
  }

  async function undo() {
    if (!trashed || busy) return;
    busy = true;
    error = undefined;
    loadFailed = false;
    back = report = undefined;
    try {
      await request("POST", `/api/${trashed.slug}/trash/${encodeURIComponent(trashed.id)}/restore`);
      trashed.restored = true;
      recount();
    } catch (e) {
      fail(e);
    } finally {
      busy = false;
    }
  }

  // A refused bulk restore's "See why" (D8): the dialog, loaded the first time it's asked for
  // with the refusal parser, so neither rides in the list's chunk. "Open read only" goes to the
  // trashed view (P24).
  let why = $state<{ Dialog: typeof RestoreProblem; id: string; title: string; refusals: Refusal[]; missingLink: boolean; opener: HTMLElement }>();
  async function seeWhy(f: Outcome["failed"][number], opener: HTMLElement) {
    try {
      const m = await import("#lib/trash/RestoreProblem.svelte");
      why = { Dialog: m.default, id: f.item.id, title: f.item.title, refusals: m.refusals(schema!.fields, f.errors ?? [], session.schemas), missingLink: f.code === "missing-link", opener };
    } catch (e) {
      fail(e);
    }
  }

  // The last one taken out of the Trash here, for its banner and Edit it (D8).
  let back = $state<{ slug: string; id: string; title: string }>();
  async function restore(doc: Doc, opener: HTMLElement) {
    if (busy) return;
    busy = true;
    error = undefined;
    loadFailed = false;
    // A list's Undo for something in the Trash now could only 404 (or undo this).
    report = trashed = undefined;
    try {
      await trashKit!.calls.restoreOne(slug, doc.id);
      back = { slug, id: doc.id, title: titleOf(schema!, doc) };
      recount();
    } catch (e) {
      // A 422's reasons are only in `errors[]` ("Validation failed" says nothing): the dialog explains them (D8).
      if (e instanceof ApiError && e.errors.length) void seeWhy({ item: { id: doc.id, title: titleOf(schema!, doc) }, reason: "", errors: e.errors, code: e.code }, opener);
      else fail(e);
    } finally {
      busy = false;
    }
  }

  // The confirm that's open: one document's Delete permanently, or Empty Trash with the count
  // it showed, which its report measures against [B14].
  let purging = $state<{ doc?: Doc; count: number; problem?: Problem }>();
  // Empty Trash's report, read out by its banner.
  let report = $state<{ slug: string; text: string }>();
  async function purge() {
    if (!purging || busy) return;
    const { doc, count } = purging;
    busy = true;
    back = report = trashed = undefined;
    try {
      const { emptied, emptyTrash, purgeOne } = trashKit!.calls;
      // Read out (D12): the row and the dialog are gone, and focus with them.
      if (doc) {
        await purgeOne(slug, doc.id);
        report = { slug, text: t("trash.bulk.purge.done", { count: 1, label: sentence(label.singular) }) };
      }
      else report = { slug, text: emptied(count, (await emptyTrash(slug)).deleted).join(" ") };
      purging = undefined;
      recount();
    } catch (e) {
      if (purging) purging = { ...purging, problem: errorText(e) };
    } finally {
      busy = false;
    }
  }
</script>

<svelte:head>
  <title>{schema ? label.plural : denied ? t("nav.users") : t("errors.notFound")} · {t("app.title")}</title>
</svelte:head>

<main>
  {#if denied}
    <NoUsers />
  {:else if !schema}
    <h1>{t("errors.notFound")}</h1>
  {:else}
    <div class="head">
      <h1 tabindex="-1" bind:this={heading}>{label.plural}</h1>
      <!-- Nothing uploads into the Trash, and it shows as a table only. -->
      {#if mayCreate && upload && !inTrash}
        <button type="button" onclick={() => uploader?.open()}>{t("media.upload")}</button>
      {:else if mayCreate}
        <a class="button" href={docHref(slug, "new")}>{addNew}</a>
      {/if}
      <!-- D2; once users.json is in (C11), which `staff` waits for. -->
      {#if staff}<a class="button" href={rolesHref()}>{t("users.manageRoles")}</a>{/if}
      <!-- Not on folders: the built-in folders collection stays out of the builder (R7). -->
      {#if session.access?.schemas && slug !== FOLDERS}
        <a class="button" href={builderHref(slug, { tab: "fields" })}>{t("types.editFields")}</a>
      {/if}
      {#if upload && !inTrash}
        <div class="views" role="group" aria-label={t("media.view")}>
          <button type="button" aria-pressed={view === "grid"} onclick={() => show("grid")}>{t("media.grid")}</button>
          <button type="button" aria-pressed={view === "list"} onclick={() => show("list")}>{t("media.list")}</button>
        </div>
      {/if}
    </div>
    {#if schema.admin?.description}<p class="description">{schema.admin.description}</p>{/if}

    {#if upload && mayCreate && !inTrash}
      <Uploads
        bind:this={uploader}
        {schema}
        folder={uploadFolder}
        note={uploadNote}
        onuploaded={() => {
          polls = 0;
          recount();
        }}
      />
    {/if}

    <div class="bar">
      {#if statusLinks.length}
        <nav aria-label={t("list.tabs")}>
          <ul>
            {#each statusLinks as s (s)}
              <li>
                <a
                  data-sveltekit-reset="false"
                  href={go({ status: s === "all" ? undefined : (s as ListState["status"]), page: 1 })}
                  aria-current={(list.status ?? "all") === s ? "page" : undefined}
                >
                  {tabNames[s]}
                  <span class="count">({counts[s] === undefined ? "…" : numbers.format(counts[s])})</span>
                </a>
              </li>
            {/each}
          </ul>
        </nav>
      {/if}
      {#if searchable.length}
          <form role="search" onsubmit={search}>
            <label class="vh" for="list-search">{t("list.search", { label: inline })}</label>
            <input id="list-search" name="search" type="search" placeholder={users && staff ? t("users.search") : undefined} bind:this={searchBox} />
            <button type="submit">{t("list.searchButton")}</button>
          </form>
      {/if}
    </div>

    <Filter fields={filterFields} rows={applied} {links} schemas={session.schemas} onapply={applyFilters} />

    <!-- Says how many there are after a search, a filter, a tab or a page change, as focus stays put. -->
    <p class="vh" role="status">
      {rows ? t("list.items", { count: rows.totalDocs }) : ""}
      {browsing && searching ? t("list.folders.searchingAll") : ""}
    </p>
    {#if browsing}
      <Folders
        {slug}
        label={inline}
        folder={list.folder}
        href={(f) => go({ folder: f, page: 1 })}
        mayCreate={mayFolder}
        bind:found
        onstart={() => (error = undefined)}
        oncreated={() => madeFolder++}
        onmissing={() => {
          missing = go({ folder: undefined, page: 1 });
          void goto(go({ folder: undefined, page: 1 }), { replaceState: true });
        }}
        onerror={fail}
      />
    {/if}
    <!-- Announced through the status line above; this is the one people see. -->
    {#if browsing && searching}<p class="note" aria-hidden="true">{t("list.folders.searchingAll")}</p>{/if}
    {#if droppedAt === page.url.pathname + page.url.search}<Banner tone="info" text={t("list.filtersDropped")} />{/if}
    {#if missing === page.url.pathname + page.url.search}<Banner tone="info" text={t("list.folders.missing")} />{/if}
    {#if error}
      <Banner text={error.text} requestId={error.requestId}>
        {#if inTrash && loadFailed}<button type="button" onclick={retry}>{t("errors.retry")}</button>{/if}
      </Banner>
    {/if}
    {#if trashed?.slug === slug}
      <Banner
        tone="info"
        text={trashed.deleted ? t("users.deleted", { title: trashed.title }) : trashed.restored ? t("list.restored", { title: trashed.title }) : t("list.trashed", { title: trashed.title })}
      >
        {#if !trashed.restored && !trashed.deleted}<button type="button" disabled={busy} onclick={undo}>{t("list.undo")}</button>{/if}
      </Banner>
    {/if}
    {#if back?.slug === slug}
      <Banner tone="info" text={t("trash.restored", { title: back.title })}><a href={docHref(slug, back.id)}>{t("trash.editIt")}</a></Banner>
    {/if}
    {#if report?.slug === slug}<Banner tone="info" text={report.text} />{/if}
    <!-- WordPress's place for it: above the table, while there's something to empty. -->
    {#if inTrash && counts.trash && trashKit}
      <div class="empty-trash">
        <button
          type="button"
          disabled={busy}
          onclick={(e) => {
            e.currentTarget.focus();
            purging = { count: counts.trash };
          }}>{t("trash.empty")}</button
        >
      </div>
    {/if}

    {#if selectable && rows && subsReady && (rows.docs.length || acted)}
      {#key slug}
        <!-- No "Select all N" for users: locked rows (U4) on other pages can't be counted without reading them all. -->
        <BulkBar
          {slug}
          label={{ one: sentence(label.singular), other: inline }}
          actions={bulk}
          count={matching ? rows.totalDocs : picks.size}
          onPage={onPage.length}
          pageFull={pageFull && onPage.length === rows.docs.length && !conditional(slug) && !users}
          total={rows.totalDocs}
          {matching}
          onselectall={() => (matching = true)}
          onclear={() => {
            picks.clear();
            matching = false;
          }}
          items={chosen}
          listKey={page.url.search}
          ondone={() => {
            picks.clear();
            matching = false;
            acted = true;
            recount();
          }}
          lead={upload && view === "grid" && !inTrash ? gridBox : undefined}
          remove={users ? ask : undefined}
          onwhy={inTrash ? seeWhy : undefined}
        />
      {/key}
    {/if}
    {#snippet gridBox()}
      <label class="page-box">{@render pageBox()}{t("bulk.selectPage")}</label>
    {/snippet}
    {#snippet tableBox()}
      <label class="box">{@render pageBox()}<span class="vh">{t("bulk.selectPage")}</span></label>
    {/snippet}
    {#snippet pageBox()}
      <input
        type="checkbox"
        checked={pageFull}
        {@attach (el) => {
          el.indeterminate = pagePartial;
        }}
        aria-disabled={switching || undefined}
        disabled={!switching && !onPage.length}
        onchange={(e) => toggled(e, pickPage, pagePartial)}
      />
    {/snippet}

    {#if rows && subsReady && rows.totalDocs === 0 && !shown.length}
      <div class="empty">
        {#if filtered}
          <p>{t("list.noMatch", { label: inline })}</p>
          {#if applied.length}
            <p>{t("list.filteredBy", { filters: inWords.format(applied.map((r) => describe(r, fieldNamed(r.field), links))) })}</p>
          {/if}
          <div class="clear">
            {#if applied.length}
              <a class="button" data-sveltekit-reset="false" href={go({ where: undefined, page: 1 })}>{t("list.clearFilters")}</a>
            {/if}
            {#if list.search || list.status || !applied.length}
              <!-- Clear in the Trash stays in the Trash. -->
              <a class="button" data-sveltekit-reset="false" href={go({ search: "", where: undefined, status: inTrash ? "trash" : undefined, page: 1 })}
                >{t("list.clear")}</a
              >
            {/if}
          </div>
        {:else}
          <p>{inTrash ? t("trash.isEmpty") : list.folder ? t("list.folders.empty") : t("list.empty", { label: inline })}</p>
          {#if mayCreate && !upload && !inTrash}
            <a class="button" href={docHref(slug, "new")}>{addNew}</a>
          {/if}
        {/if}
      </div>
    {:else if rows && subsReady && upload && view === "grid" && !inTrash}
      <Library
        {schema}
        label={label.plural}
        docs={rows.docs}
        folders={shown}
        folderHref={(f) => go({ folder: f, page: 1 })}
        more={moreFolders}
        {loadingMore}
        onmore={moreOfThem}
        own={rows.own}
        held={marker}
        {busy}
        ontrash={trash}
        picked={selectable ? (id) => picks.has(id) : undefined}
        pickable={(id) => picksRow({ id })}
        inert={switching}
        onpick={pick}
      />
      <Pager
        total={rows.totalDocs}
        page={list.page}
        limit={list.limit ?? sizes.defaultLimit}
        limits={sizes.limits}
        href={(p, l) => go({ page: p, limit: l === sizes.defaultLimit ? undefined : l })}
      />
    {:else if rows && subsReady}
      <Table
        label={label.plural}
        columns={columns.map(header)}
        rows={[...shown, ...(moreFolders > 0 ? [MORE] : []), ...rows.docs]}
        key={(d) => d.id}
        lead={selectable ? tableBox : undefined}
      >
        {#snippet row(r: Doc | Sub)}
          {#if r === MORE}
            <td colspan={columns.length + (selectable ? 1 : 0)}>
              <button type="button" class="link more" disabled={loadingMore} onclick={moreOfThem}>{t("list.folders.more", { count: moreFolders })}</button>
            </td>
          {:else if shown.includes(r as Sub)}
            {@const f = r as Sub}
            {@const count = f.count === undefined ? "…" : t("list.items", { count: f.count })}
            <!-- The name where the documents' titles are, the count in the next column. -->
            {@const countAt = columns.find((c) => c !== linkColumn) ?? linkColumn}
            {#if selectable}<td></td>{/if}
            {#each columns as c (c)}
              {#if c === linkColumn}
                <td class="title">
                  <a class="folder" data-sveltekit-reset="false" href={go({ folder: f.id, page: 1 })}><Icon name="folder" />{f.name}</a>
                  {#if countAt === c}<div class="count">{count}</div>{/if}
                </td>
              {:else}
                <td class="cell count">{c === countAt ? count : ""}</td>
              {/if}
            {/each}
          {:else}
            {@const doc = r as Doc}
            {#if selectable && !picksRow(doc)}
              <td></td>
            {:else if selectable}
              <td>
                <label class="box">
                  <input
                    type="checkbox"
                    checked={picks.has(doc.id)}
                    aria-disabled={switching || undefined}
                    onchange={(e) => toggled(e, (on) => pick(doc, on))}
                  />
                  <span class="vh">{t("bulk.select", { title: titleOf(schema, doc) })}</span>
                </label>
              </td>
            {/if}
            {#each columns as c (c)}
              {#if c === linkColumn}
                {@const name = titleOf(schema, doc)}
                {@const by = marker(doc)}
                <td class="title">
                  {#if inTrash && trashKit}
                    <a class="name" href={trashedHref(slug, doc.id)}>{#if c === title}{name}{:else}<Cell {schema} column={c} {doc} />{/if}</a>
                    <div class="actions">
                      <trashKit.Actions title={name} {busy} onrestore={(opener) => restore(doc, opener)} onpurge={() => (purging = { doc, count: 1 })} />
                    </div>
                  {:else}
                    <!-- The lock's words are in the link, so its name says them too (D10): "Theirs, Ana is editing". -->
                    <!-- One line, so the link's text starts with the title, with no space before it. -->
                    <a class="name" href={hrefOf(doc)}
                      >{#if by}<Icon name="lock" />{/if}{#if c === title}{own(doc) ? t("users.you", { name }) : name}{:else}<Cell {schema} column={c} {doc} />{/if}{#if by}<span class="vh">,</span> <span class="held">{by}</span>{/if}</a
                    >
                    <!-- Beside the link, so it isn't part of the file's name. -->
                    {#if upload && processing(doc, upload)}<span class="processing">{t("media.processing")}</span>{/if}
                    <div class="actions">
                      <a href={hrefOf(doc)}>{edits(doc) ? t("list.edit") : t("list.view")} <span class="vh">{name}</span></a>
                      {#if may(slug, "delete", rows.own, doc.id) && !locked(doc)}
                        <span aria-hidden="true">|</span>
                        <button type="button" class="link" disabled={busy} onclick={(e) => (users ? remove(doc, e.currentTarget) : trash(doc))}>
                          {users ? t("users.delete") : t("list.trash")} <span class="vh">{name}</span>
                        </button>
                      {/if}
                    </div>
                  {/if}
                </td>
              {:else if c === "deletedAt" && typeof doc.deletedAt === "string"}
                <td class="cell"><time datetime={doc.deletedAt} title={zonedTime(doc.deletedAt, browserZone())}>{ago(doc.deletedAt)}</time></td>
              {:else if c.startsWith("_scheduled.")}
                {@const at = (doc._scheduled as Record<string, string> | undefined)?.[c.slice("_scheduled.".length)]}
                <td class="cell">{#if at}<time datetime={at} title={ago(at)}>{zonedTime(at, browserZone())}</time>{/if}</td>
              {:else}
                <td class="cell">{#if c === "role" && users}{staff?.name(doc.role)}{:else}<Cell {schema} column={c} {doc} />{/if}</td>
              {/if}
            {/each}
          {/if}
        {/snippet}
      </Table>
      <Pager
        total={rows.totalDocs}
        page={list.page}
        limit={list.limit ?? sizes.defaultLimit}
        limits={sizes.limits}
        href={(p, l) => go({ page: p, limit: l === sizes.defaultLimit ? undefined : l })}
      />
    {:else if !error}
      <!-- D20: the section's skeleton until its rows can show. -->
      <Skeleton label={t("app.loading")} rows={5} />
    {/if}
  {/if}
  {#if deleting && users}<DeleteUser users={deleting.users} opener={deleting.opener} ondone={answered} oncancel={() => answered()} />{/if}
  {#if why}
    {@const open = trashedHref(slug, why.id)}
    <why.Dialog title={why.title} refusals={why.refusals} missingLink={why.missingLink} opener={why.opener} onopen={() => void goto(open)} onclose={() => (why = undefined)} />
  {/if}
  {#if purging && schema}
    <Confirm
      title={purging.doc ? t("trash.purge.title", { count: 1 }) : t("trash.empty.title", { count: purging.count })}
      action={purging.doc ? t("trash.purge") : t("trash.empty")}
      danger
      {busy}
      problem={purging.problem}
      onconfirm={purge}
      oncancel={() => (purging = undefined)}
    >
      {#if purging.doc}<p>{titleOf(schema, purging.doc)}</p>{/if}
    </Confirm>
  {/if}
</main>

<style>
  main {
    padding: 1.5rem 1rem;
  }
  .head {
    display: flex;
    flex-wrap: wrap;
    gap: 0.75rem;
    align-items: center;
  }
  h1 {
    margin: 0;
    font-size: 1.5rem;
    overflow-wrap: anywhere;
  }
  .views {
    display: inline-flex;
    margin-left: auto;
  }
  .views button {
    border-radius: 0;
  }
  .views button:first-child {
    border-radius: 4px 0 0 4px;
  }
  .views button:last-child {
    margin-left: -1px;
    border-radius: 0 4px 4px 0;
  }
  .views button[aria-pressed="true"] {
    background: var(--c-text);
    border-color: var(--c-text);
    color: var(--c-surface);
  }
  .button {
    display: inline-flex;
    align-items: center;
    box-sizing: border-box;
    text-decoration: none;
  }
  .empty-trash {
    margin: 0 0 1rem;
  }
  .description {
    margin: 0.25rem 0 0;
    color: var(--c-muted);
  }
  .bar {
    display: flex;
    flex-wrap: wrap;
    gap: 0.75rem 1.5rem;
    align-items: center;
    justify-content: space-between;
    margin: 1rem 0;
  }
  nav ul {
    display: flex;
    flex-wrap: wrap;
    gap: 0.25rem 1rem;
    margin: 0;
    padding: 0;
    list-style: none;
  }
  nav a {
    display: inline-flex;
    gap: 0.25rem;
    align-items: center;
    min-height: 1.5rem;
  }
  nav a[aria-current="page"] {
    color: var(--c-text);
    font-weight: 600;
    text-decoration: none;
  }
  .count,
  .note {
    color: var(--c-muted);
  }
  .note {
    margin: 0 0 1rem;
  }
  form {
    display: flex;
    gap: 0.5rem;
    flex: 0 1 22rem;
    min-width: 0;
  }
  form input {
    min-width: 0;
  }
  .empty {
    padding: 2rem 1rem;
    background: var(--c-surface);
    border: 1px solid var(--c-line);
    border-radius: 8px;
    text-align: center;
  }
  .empty p {
    margin: 0 0 1rem;
  }
  .clear {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem;
    justify-content: center;
  }
  /* The checkbox fills a 24 px target (WCAG 2.5.8), its label the rest. */
  .box,
  .page-box {
    display: inline-flex;
    align-items: center;
    min-width: 1.5rem;
    min-height: 1.5rem;
    margin: 0;
    font-weight: 400;
    cursor: pointer;
  }
  .page-box {
    gap: 0.5rem;
  }
  .box input,
  .page-box input {
    width: 1.125rem;
    height: 1.125rem;
    margin: 0;
    accent-color: var(--c-accent);
    cursor: pointer;
  }
  .title {
    min-width: 12rem;
    overflow-wrap: anywhere;
  }
  .processing {
    margin-left: 0.5rem;
    color: var(--c-muted);
    font-size: 0.875rem;
  }
  .name,
  .folder {
    font-weight: 600;
  }
  .folder {
    display: inline-flex;
    gap: 0.5rem;
    align-items: center;
  }
  /* Text cells keep to one line. */
  .cell {
    max-width: 16rem;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem;
    align-items: center;
    margin-top: 0.25rem;
    font-size: 0.875rem;
  }
  .actions a,
  .link {
    display: inline-flex;
    align-items: center;
    min-height: 1.5rem;
  }
  .link {
    padding: 0;
    border: 0;
    background: none;
    color: var(--c-danger);
    text-decoration: underline;
  }
  .link.more {
    color: var(--c-accent);
  }
  .name :global(svg.icon) {
    margin-right: 0.25rem;
    vertical-align: -0.2em;
  }
  .held {
    display: block;
    color: var(--c-muted);
    font-size: 0.875rem;
    font-weight: 400;
  }
  /* Row actions and the lock's words show on hover and on focus within the row, and always on
     a narrow screen. Opacity, not visibility, keeps the words in the link's name. */
  @media (min-width: 960px) and (hover: hover) {
    :global(tr):not(:hover):not(:focus-within) .actions,
    :global(tr):not(:hover):not(:focus-within) .held {
      opacity: 0;
    }
  }
</style>
