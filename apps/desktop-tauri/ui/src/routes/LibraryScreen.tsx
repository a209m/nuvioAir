import { createVirtualizer } from "@tanstack/solid-virtual";
import { createEffect, createMemo, createSignal, For, type JSX, onCleanup, Show } from "solid-js";
import {
  LoadingArc,
  NuvioChip,
  NuvioDialog,
  NuvioScreen,
  primitiveStyles,
  showToast,
} from "../components/Primitives";
import {
  IconCheck,
  IconEdit,
  IconFolder,
  IconPlus,
  IconTrash,
} from "../core/icons";
import { t } from "../core/i18nReactive";
import { isTauriRuntime, normalizeError } from "../core/ipc";
import { mediaEnginesIpc } from "../core/mediaEnginesIpc";
import { trackersGetStatus } from "../core/phase78Ipc";
import {
  librarySourcesIpc,
  resolveArtworkUrl,
  type CustomListDto,
  type LibraryItemDto,
  type LibraryLayoutModeDto,
  type LibraryListPrivacyDto,
  type LibrarySortOptionDto,
  type LibrarySourceModeDto,
  type LibraryStateDto,
  type LibraryViewModeDto,
  type LibraryWatchedFilterDto,
  type TrackingListStatusDto,
} from "../core/librarySourcesIpc";
import { router } from "../core/router";
import { DebridPanel } from "./DebridPanel";
import styles from "./LibraryScreen.module.css";

const IconCalendar = () => (
  <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
    <rect x="3" y="4.5" width="18" height="16.5" rx="2.5" />
    <path d="M8 2.5v4M16 2.5v4M3 9.5h18" />
  </svg>
);

const IconDownload = () => (
  <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
    <path d="M12 3.5v12M7.5 11.5 12 16l4.5-4.5M4.5 19.5h15" />
  </svg>
);

const IconGrid = () => (
  <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
    <rect x="3.5" y="3.5" width="7" height="7" rx="1.5" />
    <rect x="13.5" y="3.5" width="7" height="7" rx="1.5" />
    <rect x="3.5" y="13.5" width="7" height="7" rx="1.5" />
    <rect x="13.5" y="13.5" width="7" height="7" rx="1.5" />
  </svg>
);

const IconRows = () => (
  <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
    <rect x="3.5" y="4" width="17" height="6.5" rx="1.5" />
    <rect x="3.5" y="13.5" width="17" height="6.5" rx="1.5" />
  </svg>
);

const IconListPlus = () => (
  <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
    <path d="M4 6h11M4 12h11M4 18h7M18 14v6M15 17h6" />
  </svg>
);

const STATUS_TABS: readonly { value: TrackingListStatusDto | "ALL"; label: string }[] = [
  { value: "ALL", label: "All" },
  { value: "WATCHING", label: "Watching" },
  { value: "PLAN_TO_WATCH", label: "Plan to Watch" },
  { value: "ON_HOLD", label: "On Hold" },
  { value: "COMPLETED", label: "Completed" },
  { value: "DROPPED", label: "Dropped" },
];

const SORT_LABELS: Record<LibrarySortOptionDto, string> = {
  DEFAULT: "Provider Order",
  ADDED_DESC: "Recently Added",
  ADDED_ASC: "Oldest Added",
  RELEASED_DESC: "Newest Release",
  RELEASED_ASC: "Oldest Release",
  TITLE_ASC: "Title A–Z",
  TITLE_DESC: "Title Z–A",
};

const SOURCE_MODES: readonly LibrarySourceModeDto[] = ["LOCAL", "TRAKT", "SIMKL", "MDBLIST"];

function DisintegratingContainer(props: {
  disintegrating: boolean;
  children: JSX.Element;
}) {
  return (
    <div class={`${styles.cardWrap} ${props.disintegrating ? styles.cardDisintegrating : ""}`}>
      {props.children}
    </div>
  );
}

export function LibraryScreen(props: { active?: boolean; onToggleFullscreen?: () => void }) {
  const [viewMode, setViewMode] = createSignal<LibraryViewModeDto>("SAVED");
  const [sourceMode, setSourceMode] = createSignal<LibrarySourceModeDto>("LOCAL");
  const [layoutMode, setLayoutMode] = createSignal<LibraryLayoutModeDto>("HORIZONTAL");
  const [statusFilter, setStatusFilter] = createSignal<TrackingListStatusDto | "ALL">("ALL");
  const [sortOption, setSortOption] = createSignal<LibrarySortOptionDto>("ADDED_DESC");
  const [selectedType, setSelectedType] = createSignal<string>("");
  const [selectedGenre, setSelectedGenre] = createSignal<string>("");
  const [selectedYear, setSelectedYear] = createSignal<string>("");
  const [watchedFilter, setWatchedFilter] = createSignal<LibraryWatchedFilterDto>("ALL");

  const [state, setState] = createSignal<LibraryStateDto | null>(null);
  const [hasEnabledServers, setHasEnabledServers] = createSignal(false);
  const [hasConnectedTracker, setHasConnectedTracker] = createSignal(false);
  const [loading, setLoading] = createSignal(true);
  const [error, setError] = createSignal<string | null>(null);
  const [disintegratingKeys, setDisintegratingKeys] = createSignal<Set<string>>(new Set());

  const isCleanEmptyLocal = createMemo(
    () =>
      !loading() &&
      viewMode() === "SAVED" &&
      sourceMode() === "LOCAL" &&
      statusFilter() === "ALL" &&
      (state()?.total_count ?? 0) === 0 &&
      (state()?.custom_lists.length ?? 0) === 0 &&
      !(state()?.has_servers ?? false) &&
      !hasEnabledServers() &&
      !hasConnectedTracker(),
  );

  const visibleViewModes = createMemo<readonly ("SAVED" | "CLOUD" | "SERVERS")[]>(() =>
    hasEnabledServers() ? ["SAVED", "CLOUD", "SERVERS"] : ["SAVED", "CLOUD"],
  );

  // Custom list modal
  const [listsModalOpen, setListsModalOpen] = createSignal(false);
  const [editingListId, setEditingListId] = createSignal<string | null>(null);
  const [listName, setListName] = createSignal("");
  const [listDesc, setListDesc] = createSignal("");
  const [listPrivacy, setListPrivacy] = createSignal<LibraryListPrivacyDto>("PRIVATE");
  const [savingList, setSavingList] = createSignal(false);

  // Virtualized vertical grid (deferred connect check avoids Solid <template> null defaultView)
  const [scrollEl, setScrollEl] = createSignal<HTMLDivElement | null>(null);
  const attachScrollRef = (el: HTMLDivElement | undefined) => {
    if (!el) {
      setScrollEl(null);
      return;
    }
    if (el.isConnected && el.ownerDocument.defaultView) {
      setScrollEl(el);
    } else {
      queueMicrotask(() => {
        if (mounted && el.isConnected && el.ownerDocument.defaultView) {
          setScrollEl(el);
        }
      });
    }
  };
  const [gridCols, setGridCols] = createSignal(5);

  let reqSeq = 0;
  let mounted = true;
  const removeTimers = new Set<number>();

  onCleanup(() => {
    mounted = false;
    for (const id of removeTimers) window.clearTimeout(id);
    removeTimers.clear();
  });

  createEffect(() => {
    const el = scrollEl();
    const updateCols = () => {
      const w = el?.clientWidth || window.innerWidth - 120;
      setGridCols(Math.max(2, Math.floor((w + 16) / 186)));
    };
    updateCols();
    window.addEventListener("resize", updateCols);
    onCleanup(() => window.removeEventListener("resize", updateCols));
  });

  const loadLibrary = async () => {
    const seq = ++reqSeq;
    setLoading(true);
    setError(null);
    try {
      const res = await librarySourcesIpc.libraryGetState({
        source_mode: sourceMode(),
        layout_mode: layoutMode(),
        status: statusFilter(),
        sort_option: sortOption(),
        content_type: selectedType() || null,
        genre: selectedGenre() || null,
        year: selectedYear() || null,
        watched: watchedFilter(),
      });
      if (!mounted || seq !== reqSeq) return;
      setState(res);
    } catch (err) {
      if (!mounted || seq !== reqSeq) return;
      setError(normalizeError(err));
    } finally {
      if (mounted && seq === reqSeq) setLoading(false);
    }
  };

  createEffect(() => {
    void sourceMode();
    void layoutMode();
    void statusFilter();
    void sortOption();
    void selectedType();
    void selectedGenre();
    void selectedYear();
    void watchedFilter();
    if (viewMode() === "SAVED") {
      void loadLibrary();
    }
  });

  const probeSources = () => {
    void mediaEnginesIpc
      .serversList()
      .then((list) => {
        if (mounted) setHasEnabledServers(list.some((s) => s.enabled));
      })
      .catch(() => {
        // Leave Servers chip hidden if probe fails.
      });
    void trackersGetStatus()
      .then((st) => {
        if (mounted) {
          setHasConnectedTracker(
            Boolean(st.trakt.connected || st.simkl.connected || st.mdblist.connected),
          );
        }
      })
      .catch(() => {
        // Keep empty local state clean if tracker status probe fails.
      });
  };

  let wasActive = false;
  let didInitialActivate = false;
  createEffect(() => {
    const isActive = props.active ?? true;
    const entered = isActive && !wasActive;
    wasActive = isActive;
    if (!entered || !isTauriRuntime()) return;
    probeSources();
    if (didInitialActivate && viewMode() === "SAVED") {
      void loadLibrary();
    }
    didInitialActivate = true;
  });

  const watchedKeySet = createMemo(() => new Set(state()?.watched_keys ?? []));
  const isItemWatched = (item: LibraryItemDto) => watchedKeySet().has(`${item.type}:${item.id}`);

  const gridRows = createMemo(() => {
    const items = state()?.items ?? [];
    const cols = gridCols();
    const rows: LibraryItemDto[][] = [];
    for (let i = 0; i < items.length; i += cols) {
      rows.push(items.slice(i, i + cols));
    }
    return rows;
  });

  const rowVirtualizer = createVirtualizer({
    get count() {
      return gridRows().length;
    },
    getScrollElement: () => scrollEl(),
    estimateSize: () => 328,
    overscan: 3,
  });

  const handleRemoveItem = (item: LibraryItemDto) => {
    const key = `${item.type}:${item.id}`;
    if (disintegratingKeys().has(key)) return;
    setDisintegratingKeys((prev) => new Set(prev).add(key));
    const reduced = window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;
    const tid = window.setTimeout(async () => {
      removeTimers.delete(tid);
      try {
        await librarySourcesIpc.libraryRemoveItem(item.type, item.id);
        if (!mounted) return;
        showToast(`Removed ${item.name}`);
        await loadLibrary();
      } catch (err) {
        if (!mounted) return;
        setError(normalizeError(err));
      } finally {
        if (mounted) {
          setDisintegratingKeys((prev) => {
            const next = new Set(prev);
            next.delete(key);
            return next;
          });
        }
      }
    }, reduced ? 100 : 380);
    removeTimers.add(tid);
  };

  const handleSetStatus = async (item: LibraryItemDto, status: TrackingListStatusDto) => {
    try {
      await librarySourcesIpc.librarySetStatus(item.type, item.id, status);
      if (!mounted) return;
      showToast(`${item.name} -> ${status.replace(/_/g, " ")}`);
      await loadLibrary();
    } catch (err) {
      if (!mounted) return;
      setError(normalizeError(err));
    }
  };

  const handleToggleWatched = async (item: LibraryItemDto) => {
    const nextWatched = !isItemWatched(item);
    try {
      await librarySourcesIpc.libraryToggleWatched({
        content_type: item.type,
        content_id: item.id,
        watched: nextWatched,
      });
      if (!mounted) return;
      await loadLibrary();
    } catch (err) {
      if (!mounted) return;
      setError(normalizeError(err));
    }
  };

  const openNewList = () => {
    setEditingListId(null);
    setListName("");
    setListDesc("");
    setListPrivacy("PRIVATE");
  };

  const openEditList = (list: CustomListDto) => {
    setEditingListId(list.id);
    setListName(list.name);
    setListDesc(list.description ?? "");
    setListPrivacy(list.privacy);
  };

  const handleSaveList = async (e: Event) => {
    e.preventDefault();
    const trimmed = listName().trim();
    if (!trimmed) return;
    setSavingList(true);
    try {
      const updated = await librarySourcesIpc.libraryListUpsert({
        id: editingListId() ?? `list-${Date.now()}`,
        name: trimmed,
        description: listDesc().trim() || null,
        privacy: listPrivacy(),
        item_count: 0,
        created_at_ms: Date.now(),
        updated_at_ms: Date.now(),
      });
      if (!mounted) return;
      setState((prev) => (prev ? { ...prev, custom_lists: updated } : prev));
      openNewList();
      showToast("List saved");
    } catch (err) {
      if (!mounted) return;
      setError(normalizeError(err));
    } finally {
      if (mounted) setSavingList(false);
    }
  };

  const handleDeleteList = async (listId: string) => {
    try {
      const updated = await librarySourcesIpc.libraryListDelete(listId);
      if (!mounted) return;
      setState((prev) => (prev ? { ...prev, custom_lists: updated } : prev));
      showToast("List deleted");
    } catch (err) {
      if (!mounted) return;
      setError(normalizeError(err));
    }
  };

  const renderCard = (item: LibraryItemDto, focusPrefix: string) => {
    const key = `${item.type}:${item.id}`;
    const art = resolveArtworkUrl(item.poster ?? item.banner);
    const watched = isItemWatched(item);
    return (
      <DisintegratingContainer disintegrating={disintegratingKeys().has(key)}>
        <button
          type="button"
          class={`${styles.posterBtn} nuvio-card-depth`}
          data-focus-id={`${focusPrefix}-${item.type}-${item.id}`}
          onClick={() =>
            router.push({
              name: "Detail",
              type: item.type,
              id: item.id,
              title: item.name,
            })
          }
        >
          <Show
            when={art}
            fallback={
              <div class={styles.posterFallback}>
                <span class="nuvio-label-xs" style={{ color: "var(--text-muted)" }}>
                  {item.type.toUpperCase()}
                </span>
                <span class="type-title-medium">{item.name}</span>
              </div>
            }
          >
            {(src) => <img class={styles.posterImg} src={src()} alt={item.name} loading="lazy" />}
          </Show>
          <Show when={item.imdb_rating}>
            <span class={styles.ratingPill}>IMDb {item.imdb_rating}</span>
          </Show>
          <Show when={watched}>
            <span class={styles.watchedBadge} aria-label="Watched">
              <IconCheck size={14} />
            </span>
          </Show>
        </button>

        <div class={styles.cardMeta}>
          <span class={styles.cardTitle}>{item.name}</span>
          <div class={styles.cardSub}>
            <span class={styles.cardSubYear}>{item.release_info ?? item.type}</span>
            <span class={styles.cardSubStatus}>{(item.status ?? "PLAN_TO_WATCH").replace(/_/g, " ")}</span>
          </div>
        </div>
        <div class={styles.cardActions}>
          <select
            class={styles.cardStatusSelect}
            aria-label={`Status for ${item.name}`}
            value={item.status ?? "PLAN_TO_WATCH"}
            onChange={(e) => void handleSetStatus(item, e.currentTarget.value as TrackingListStatusDto)}
          >
            <option value="WATCHING">Watching</option>
            <option value="PLAN_TO_WATCH">Plan to Watch</option>
            <option value="ON_HOLD">On Hold</option>
            <option value="COMPLETED">Completed</option>
            <option value="DROPPED">Dropped</option>
          </select>
          <button
            type="button"
            class={`${styles.miniBtn} ${styles.miniIconBtn} ${watched ? styles.miniBtnWatched : ""}`}
            aria-label={watched ? `Mark ${item.name} unwatched` : `Mark ${item.name} watched`}
            aria-pressed={watched}
            title={watched ? "Unwatch" : "Watch"}
            onClick={() => void handleToggleWatched(item)}
          >
            <IconCheck size={12} />
          </button>
          <button
            type="button"
            class={`${styles.miniBtn} ${styles.miniIconBtn} ${styles.miniBtnDanger}`}
            aria-label={`Remove ${item.name}`}
            title={`Remove ${item.name}`}
            onClick={() => handleRemoveItem(item)}
          >
            <IconTrash size={12} />
          </button>
        </div>
      </DisintegratingContainer>
    );
  };

  return (
    <NuvioScreen
      title={t("library_title")}
      onToggleFullscreen={props.onToggleFullscreen}
      actions={
        <>
          <Show when={viewMode() === "SAVED"}>
            <button
              type="button"
              class={styles.headerIconBtn}
              data-focus-id={layoutMode() === "HORIZONTAL" ? "library-layout-vertical" : "library-layout-horizontal"}
              aria-label={layoutMode() === "HORIZONTAL" ? "Switch to grid view" : "Switch to shelves view"}
              title={layoutMode() === "HORIZONTAL" ? "Grid view" : "Shelves view"}
              onClick={() => setLayoutMode((m) => (m === "HORIZONTAL" ? "VERTICAL" : "HORIZONTAL"))}
            >
              <Show when={layoutMode() === "HORIZONTAL"} fallback={<IconRows />}>
                <IconGrid />
              </Show>
            </button>
          </Show>
          <button
            type="button"
            class={styles.headerIconBtn}
            data-focus-id="library-open-calendar"
            aria-label={t("calendar_title")}
            title={t("calendar_title")}
            onClick={() => router.push({ name: "Calendar", title: t("calendar_title") })}
          >
            <IconCalendar />
          </button>
          <button
            type="button"
            class={styles.headerIconBtn}
            data-focus-id="library-open-downloads"
            aria-label="Downloads"
            title="Downloads"
            onClick={() => router.push({ name: "Downloads", title: "Downloads" })}
          >
            <IconDownload />
          </button>
          <Show when={viewMode() === "SAVED"}>
            <button
              type="button"
              class={styles.headerIconBtn}
              data-focus-id="library-manage-lists"
              aria-label="Manage custom lists"
              title="Custom Lists"
              onClick={() => setListsModalOpen(true)}
            >
              <IconListPlus />
            </button>
          </Show>
        </>
      }
    >
      <div class={styles.container} data-focus-group="library_root">
        {/* Source switch strip matching LibraryScreen.kt & ref/library_1280.png */}
        <div class={styles.sourceRow}>
          <div class={styles.chipStrip} role="tablist" aria-label="Library view mode">
            <For each={visibleViewModes()}>
              {(mode) => (
                <button
                  type="button"
                  role="tab"
                  data-focus-id={`library-view-${mode.toLowerCase()}`}
                  aria-selected={viewMode() === mode}
                  class={`${styles.libraryChip} ${viewMode() === mode ? styles.libraryChipSelected : ""}`}
                  onClick={() => setViewMode(mode)}
                >
                  {mode === "SAVED" ? "Saved" : mode === "CLOUD" ? "Cloud" : "Media Servers"}
                </button>
              )}
            </For>
          </div>

          <Show when={viewMode() === "SAVED" && !isCleanEmptyLocal()}>
            <div class={styles.controlsRow}>
              <select
                class={styles.filterSelect}
                aria-label="Tracking source"
                value={sourceMode()}
                onChange={(e) => setSourceMode(e.currentTarget.value as LibrarySourceModeDto)}
              >
                <For each={SOURCE_MODES}>
                  {(m) => <option value={m}>{m}</option>}
                </For>
              </select>

              <select
                class={styles.filterSelect}
                aria-label="Sort library"
                value={sortOption()}
                onChange={(e) => setSortOption(e.currentTarget.value as LibrarySortOptionDto)}
              >
                <For
                  each={
                    state()?.available_sorts ??
                    (["ADDED_DESC", "ADDED_ASC", "TITLE_ASC", "TITLE_DESC"] as const)
                  }
                >
                  {(opt) => <option value={opt}>{SORT_LABELS[opt]}</option>}
                </For>
              </select>
            </div>
          </Show>
        </div>

        <Show when={viewMode() === "CLOUD"}>
          <DebridPanel mode="cloud" />
        </Show>

        <Show when={viewMode() === "SERVERS"}>
          <div class={`${styles.emptyState} nuvio-surface-edge`}>
            <span class={styles.emptyIconBox}>
              <IconFolder size={24} />
            </span>
            <span class="type-title-large">Media Server Libraries</span>
            <span class="nuvio-body-sm" style={{ "max-width": "480px" }}>
              Connect Jellyfin, Emby, Plex, or Silo to browse server shelves inside your Library.
            </span>
            <button
              type="button"
              class={primitiveStyles.btnPrimary}
              onClick={() => router.push({ name: "MediaServers", title: "Media Servers" })}
            >
              Configure Media Servers
            </button>
          </div>
        </Show>

        <Show when={viewMode() === "SAVED"}>
          <Show when={error()}>
            {(msg) => <div class={styles.errorBox} role="alert">{msg()}</div>}
          </Show>

          {/* Status filter chips (hidden in clean empty state per ref/library_1280.png) */}
          <Show when={!isCleanEmptyLocal()}>
            <div class={styles.chipStrip} role="tablist" aria-label="Library status tabs">
              <For each={STATUS_TABS}>
                {(tab) => {
                  const count = () => state()?.status_counts[tab.value] ?? 0;
                  return (
                    <button
                      type="button"
                      data-focus-id={`library-status-${tab.value.toLowerCase()}`}
                      aria-pressed={statusFilter() === tab.value}
                      class={`${styles.libraryChip} ${statusFilter() === tab.value ? styles.libraryChipSelected : ""}`}
                      onClick={() => setStatusFilter(tab.value)}
                    >
                      <span>{tab.label}</span>
                      <span class={styles.chipCount}>{count()}</span>
                    </button>
                  );
                }}
              </For>
            </div>
          </Show>

          {/* Faceted filters in grid mode */}
          <Show when={layoutMode() === "VERTICAL"}>
            <div class={styles.controlsRow}>
              <select
                class={styles.filterSelect}
                aria-label="Filter by type"
                value={selectedType()}
                onChange={(e) => setSelectedType(e.currentTarget.value)}
              >
                <option value="">All Types ({state()?.total_count ?? 0})</option>
                <For each={state()?.available_types ?? []}>
                  {(opt) => (
                    <option value={opt.key}>
                      {opt.key} ({opt.count})
                    </option>
                  )}
                </For>
              </select>

              <select
                class={styles.filterSelect}
                aria-label="Filter by genre"
                value={selectedGenre()}
                onChange={(e) => setSelectedGenre(e.currentTarget.value)}
              >
                <option value="">All Genres</option>
                <For each={state()?.available_genres ?? []}>
                  {(opt) => (
                    <option value={opt.key}>
                      {opt.key} ({opt.count})
                    </option>
                  )}
                </For>
              </select>

              <select
                class={styles.filterSelect}
                aria-label="Filter by year"
                value={selectedYear()}
                onChange={(e) => setSelectedYear(e.currentTarget.value)}
              >
                <option value="">All Years</option>
                <For each={state()?.available_years ?? []}>
                  {(opt) => (
                    <option value={opt.key}>
                      {opt.key} ({opt.count})
                    </option>
                  )}
                </For>
              </select>

              <select
                class={styles.filterSelect}
                aria-label="Filter by watched state"
                value={watchedFilter()}
                onChange={(e) => setWatchedFilter(e.currentTarget.value as LibraryWatchedFilterDto)}
              >
                <option value="ALL">All ({state()?.watched_counts.all ?? 0})</option>
                <option value="WATCHED">Watched ({state()?.watched_counts.watched ?? 0})</option>
                <option value="UNWATCHED">Unwatched ({state()?.watched_counts.unwatched ?? 0})</option>
              </select>
            </div>
          </Show>

          <Show when={!loading()} fallback={<LoadingArc size={28} />}>
            <Show
              when={layoutMode() === "HORIZONTAL"}
              fallback={
                <Show
                  when={(state()?.items.length ?? 0) > 0}
                  fallback={
                    <div class={`${styles.emptyState} nuvio-surface-edge`}>
                      <span class="type-title-large">No matching titles</span>
                      <span class="nuvio-body-sm">Adjust filters or save titles from Home or Search.</span>
                    </div>
                  }
                >
                  <div ref={attachScrollRef} class={styles.virtualViewport}>
                    <div
                      class={styles.virtualInner}
                      style={{ height: `${rowVirtualizer.getTotalSize()}px` }}
                    >
                      <For each={rowVirtualizer.getVirtualItems()}>
                        {(vRow) => {
                          const rowItems = () => gridRows()[vRow.index] ?? [];
                          return (
                            <div
                              class={styles.virtualGridRow}
                              style={{
                                transform: `translateY(${vRow.start}px)`,
                                "grid-template-columns": `repeat(${gridCols()}, minmax(0, 1fr))`,
                              }}
                            >
                              <For each={rowItems()}>
                                {(item) => renderCard(item, "lib-grid")}
                              </For>
                            </div>
                          );
                        }}
                      </For>
                    </div>
                  </div>
                </Show>
              }
            >
              <Show
                when={(state()?.shelves.length ?? 0) > 0}
                fallback={
                  <div class={styles.emptyState}>
                    <span class={styles.emptyTitle}>Your library is empty</span>
                    <span class={styles.emptyMessage}>
                      Saved titles will appear here after you tap Save on a details screen.
                    </span>
                  </div>
                }
              >
                <For each={state()?.shelves ?? []}>
                  {(shelf) => (
                    <section class={styles.shelf}>
                      <div class={styles.shelfHeader}>
                        <div class={styles.shelfTitleRow}>
                          <h2 class="type-title-large">{shelf.display_title}</h2>
                          <span class={styles.shelfCount}>{shelf.total_count}</span>
                        </div>
                        <Show when={shelf.has_more}>
                          <NuvioChip onClick={() => setLayoutMode("VERTICAL")}>
                            View All
                          </NuvioChip>
                        </Show>
                      </div>
                      <div class={styles.shelfRow}>
                        <For each={shelf.items.slice(0, 18)}>
                          {(item) => (
                            <div class={styles.shelfCardWrap}>
                              {renderCard(item, `lib-shelf-${shelf.section_type}`)}
                            </div>
                          )}
                        </For>
                      </div>
                    </section>
                  )}
                </For>
              </Show>
            </Show>
          </Show>
        </Show>
      </div>

      {/* Custom list editor modal */}
      <NuvioDialog
        open={listsModalOpen()}
        title="Custom Lists"
        onClose={() => setListsModalOpen(false)}
      >
        <div class={styles.customListsWrap}>
          <For each={state()?.custom_lists ?? []}>
            {(list) => (
              <div class={`${styles.customListRow} nuvio-surface-edge`}>
                <div style={{ "min-width": 0 }}>
                  <div class="type-label-large">{list.name}</div>
                  <div class="nuvio-body-sm" style={{ color: "var(--text-muted)" }}>
                    {list.privacy} · {list.item_count} items
                  </div>
                </div>
                <div class={styles.controlsRow}>
                  <button
                    type="button"
                    class={styles.miniBtn}
                    onClick={() => openEditList(list)}
                  >
                    <IconEdit size={13} />
                    <span>Edit</span>
                  </button>
                  <button
                    type="button"
                    class={`${styles.miniBtn} ${styles.miniBtnDanger}`}
                    aria-label={`Delete ${list.name}`}
                    onClick={() => void handleDeleteList(list.id)}
                  >
                    <IconTrash size={13} />
                  </button>
                </div>
              </div>
            )}
          </For>
        </div>

        <form class={styles.formCol} onSubmit={(e) => void handleSaveList(e)}>
          <label class={styles.fieldLabel}>
            <span>{editingListId() ? "Edit list name" : "New list name"}</span>
            <input
              type="text"
              class={styles.textInput}
              required
              placeholder="e.g. Weekend Sci-Fi"
              value={listName()}
              onInput={(e) => setListName(e.currentTarget.value)}
            />
          </label>

          <Show when={state()?.supports_list_description ?? true}>
            <label class={styles.fieldLabel}>
              <span>Description</span>
              <textarea
                class={styles.textarea}
                placeholder="Optional note"
                value={listDesc()}
                onInput={(e) => setListDesc(e.currentTarget.value)}
              />
            </label>
          </Show>

          <div class={styles.fieldLabel}>
            <span>Privacy</span>
            <div class={styles.controlsRow}>
              <For
                each={
                  state()?.available_privacies ??
                  (["PRIVATE", "PUBLIC", "LINK", "FRIENDS"] as const)
                }
              >
                {(priv) => (
                  <NuvioChip active={listPrivacy() === priv} onClick={() => setListPrivacy(priv)}>
                    {priv}
                  </NuvioChip>
                )}
              </For>
            </div>
          </div>

          <div class={styles.controlsRow} style={{ "justify-content": "flex-end" }}>
            <Show when={editingListId()}>
              <button type="button" class={primitiveStyles.btnSecondary} onClick={openNewList}>
                Cancel edit
              </button>
            </Show>
            <button
              type="submit"
              class={primitiveStyles.btnPrimary}
              disabled={savingList() || !listName().trim()}
            >
              {editingListId() ? "Update list" : "Create list"}
            </button>
          </div>
        </form>
      </NuvioDialog>
    </NuvioScreen>
  );
}
