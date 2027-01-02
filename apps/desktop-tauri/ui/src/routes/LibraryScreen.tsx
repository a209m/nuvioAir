import { createVirtualizer } from "@tanstack/solid-virtual";
import { createEffect, createMemo, createSignal, For, type JSX, onCleanup, Show } from "solid-js";
import { Portal } from "solid-js/web";
import {
  LoadingArc,
  NuvioChip,
  NuvioDialog,
  NuvioDropdownChip,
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

function readUiScale(): number {
  if (typeof document === "undefined" || typeof window === "undefined") return 1;
  const parsed = Number.parseFloat(
    window.getComputedStyle(document.documentElement).getPropertyValue("--ui-scale"),
  );
  return Number.isFinite(parsed) && parsed > 0 ? parsed : 1;
}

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

const savedLibraryState: {
  epoch: number;
  viewMode: LibraryViewModeDto;
  sourceMode: LibrarySourceModeDto;
  layoutMode: LibraryLayoutModeDto;
  statusFilter: TrackingListStatusDto | "ALL";
  sortOption: LibrarySortOptionDto;
  selectedType: string;
  selectedGenre: string;
  selectedYear: string;
  watchedFilter: LibraryWatchedFilterDto;
} = {
  epoch: -1,
  viewMode: "SAVED",
  sourceMode: "LOCAL",
  layoutMode: "HORIZONTAL",
  statusFilter: "ALL",
  sortOption: "ADDED_DESC",
  selectedType: "",
  selectedGenre: "",
  selectedYear: "",
  watchedFilter: "ALL",
};

export function LibraryScreen(props: {
  active?: boolean;
  profileEpoch?: number;
  onToggleFullscreen?: () => void;
}) {
  const epoch = props.profileEpoch ?? 0;
  if (savedLibraryState.epoch !== epoch) {
    savedLibraryState.epoch = epoch;
    savedLibraryState.viewMode = "SAVED";
    savedLibraryState.sourceMode = "LOCAL";
    savedLibraryState.layoutMode = "HORIZONTAL";
    savedLibraryState.statusFilter = "ALL";
    savedLibraryState.sortOption = "ADDED_DESC";
    savedLibraryState.selectedType = "";
    savedLibraryState.selectedGenre = "";
    savedLibraryState.selectedYear = "";
    savedLibraryState.watchedFilter = "ALL";
  }
  const [viewMode, setViewMode] = createSignal<LibraryViewModeDto>(savedLibraryState.viewMode);
  const [sourceMode, setSourceMode] = createSignal<LibrarySourceModeDto>(savedLibraryState.sourceMode);
  const [layoutMode, setLayoutMode] = createSignal<LibraryLayoutModeDto>(savedLibraryState.layoutMode);
  const [statusFilter, setStatusFilter] = createSignal<TrackingListStatusDto | "ALL">(savedLibraryState.statusFilter);
  const [sortOption, setSortOption] = createSignal<LibrarySortOptionDto>(savedLibraryState.sortOption);
  const [selectedType, setSelectedType] = createSignal<string>(savedLibraryState.selectedType);
  const [selectedGenre, setSelectedGenre] = createSignal<string>(savedLibraryState.selectedGenre);
  const [selectedYear, setSelectedYear] = createSignal<string>(savedLibraryState.selectedYear);
  const [watchedFilter, setWatchedFilter] = createSignal<LibraryWatchedFilterDto>(savedLibraryState.watchedFilter);

  createEffect(() => {
    if ((props.profileEpoch ?? 0) !== savedLibraryState.epoch) return;
    savedLibraryState.viewMode = viewMode();
    savedLibraryState.sourceMode = sourceMode();
    savedLibraryState.layoutMode = layoutMode();
    savedLibraryState.statusFilter = statusFilter();
    savedLibraryState.sortOption = sortOption();
    savedLibraryState.selectedType = selectedType();
    savedLibraryState.selectedGenre = selectedGenre();
    savedLibraryState.selectedYear = selectedYear();
    savedLibraryState.watchedFilter = watchedFilter();
  });

  const [state, setState] = createSignal<LibraryStateDto | null>(null);
  const [hasEnabledServers, setHasEnabledServers] = createSignal(false);
  const [hasConnectedTracker, setHasConnectedTracker] = createSignal(false);
  const [loading, setLoading] = createSignal(true);
  const [error, setError] = createSignal<string | null>(null);
  const [disintegratingKeys, setDisintegratingKeys] = createSignal<Set<string>>(new Set());
  const [cardMenu, setCardMenu] = createSignal<{
    item: LibraryItemDto;
    x: number;
    y: number;
    triggerEl: HTMLButtonElement | null;
    viaKeyboard: boolean;
  } | null>(null);
  let menuRef: HTMLDivElement | undefined;

  const openCardMenu = (
    item: LibraryItemDto,
    triggerEl: HTMLButtonElement | null,
    clientX: number,
    clientY: number,
    viaKeyboard: boolean,
  ) => {
    const vw = typeof window !== "undefined" ? window.innerWidth : 1280;
    const vh = typeof window !== "undefined" ? window.innerHeight : 820;
    let rawX = clientX;
    let rawY = clientY;
    if ((viaKeyboard || (clientX === 0 && clientY === 0)) && triggerEl) {
      const rect = triggerEl.getBoundingClientRect();
      rawX = rect.left + rect.width * 0.5;
      rawY = rect.top + rect.height * 0.5;
    }
    const menuW = 264;
    const menuH = 400;
    const x = Math.max(12, Math.min(rawX, Math.max(12, vw - menuW - 12)));
    const y = Math.max(12, Math.min(rawY, Math.max(12, vh - menuH - 12)));
    setCardMenu({ item, x, y, triggerEl, viaKeyboard });
  };

  const closeCardMenu = (restoreFocus = false) => {
    const prev = cardMenu();
    setCardMenu(null);
    if (restoreFocus && prev?.viaKeyboard && prev.triggerEl?.isConnected) {
      prev.triggerEl.focus();
    }
  };

  createEffect(() => {
    const active = props.active ?? true;
    const vm = viewMode();
    void layoutMode();
    if (!active || vm !== "SAVED") {
      setCardMenu(null);
      return;
    }
    setCardMenu(null);
  });

  createEffect(() => {
    const menu = cardMenu();
    if (!menu) return;
    if (menu.viaKeyboard) {
      queueMicrotask(() => {
        const first = menuRef?.querySelector<HTMLButtonElement>('[role^="menuitem"]');
        first?.focus();
      });
    }
    const unregister = router.registerBackHandler(() => {
      closeCardMenu(true);
      return true;
    });
    const onPointerDown = (e: PointerEvent) => {
      const target = e.target as HTMLElement | null;
      if (target?.closest('[data-library-card-menu="true"]')) return;
      closeCardMenu(false);
    };
    const onScrollOrResize = () => closeCardMenu(false);
    window.addEventListener("pointerdown", onPointerDown, true);
    window.addEventListener("scroll", onScrollOrResize, { capture: true, passive: true });
    window.addEventListener("resize", onScrollOrResize);
    onCleanup(() => {
      unregister();
      window.removeEventListener("pointerdown", onPointerDown, true);
      window.removeEventListener("scroll", onScrollOrResize, true);
      window.removeEventListener("resize", onScrollOrResize);
    });
  });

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
  const [uiScale, setUiScale] = createSignal(readUiScale());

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
      const scale = readUiScale();
      setUiScale(scale);
      const w = el?.clientWidth || window.innerWidth - 120;
      setGridCols(Math.max(2, Math.floor((w + 16 * scale) / (192 * scale))));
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
    getItemKey: (index) => {
      const first = gridRows()[index]?.[0];
      return first ? `${gridCols()}:${first.type}:${first.id}` : `lib-empty-${index}`;
    },
    estimateSize: () => Math.round(352 * uiScale()),
    overscan: 3,
  });

  const measureRow = (el: HTMLDivElement) => {
    if (el.isConnected) {
      rowVirtualizer.measureElement(el);
    } else {
      queueMicrotask(() => {
        if (mounted && el.isConnected) rowVirtualizer.measureElement(el);
      });
    }
  };

  createEffect(() => {
    void uiScale();
    void gridCols();
    void layoutMode();
    void gridRows().length;
    const first = gridRows()[0]?.[0];
    void (first ? `${first.type}:${first.id}` : "");
    queueMicrotask(() => {
      if (mounted && layoutMode() === "VERTICAL" && !loading() && gridRows().length > 0) {
        rowVirtualizer.measure();
      }
    });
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
    const art = resolveArtworkUrl(item.poster ?? item.banner, 500);
    const watched = isItemWatched(item);
    let btnRef: HTMLButtonElement | undefined;
    let longPressTimer = 0;
    let lpStartX = 0;
    let lpStartY = 0;
    let suppressNextClick = false;
    const clearLongPress = () => {
      if (longPressTimer) {
        window.clearTimeout(longPressTimer);
        longPressTimer = 0;
      }
    };
    onCleanup(clearLongPress);
    const isDisintegrating = () => disintegratingKeys().has(key);

    return (
      <DisintegratingContainer disintegrating={isDisintegrating()}>
        <button
          ref={btnRef}
          type="button"
          class={`${styles.posterBtn} nuvio-card-depth`}
          data-focus-id={`${focusPrefix}-${item.type}-${item.id}`}
          disabled={isDisintegrating()}
          onClick={(e) => {
            if (suppressNextClick) {
              suppressNextClick = false;
              e.preventDefault();
              return;
            }
            router.push({
              name: "Detail",
              type: item.type,
              id: item.id,
              title: item.name,
            });
          }}
          onContextMenu={(e) => {
            e.preventDefault();
            e.stopPropagation();
            if (!isDisintegrating()) {
              openCardMenu(item, btnRef ?? null, e.clientX, e.clientY, e.clientX === 0 && e.clientY === 0);
            }
          }}
          onKeyDown={(e) => {
            if (e.key === "ContextMenu" || (e.shiftKey && e.key === "F10")) {
              e.preventDefault();
              e.stopPropagation();
              if (!isDisintegrating()) {
                openCardMenu(item, btnRef ?? null, 0, 0, true);
              }
            }
          }}
          onPointerDown={(e) => {
            if (e.pointerType !== "touch" || isDisintegrating()) return;
            clearLongPress();
            suppressNextClick = false;
            lpStartX = e.clientX;
            lpStartY = e.clientY;
            longPressTimer = window.setTimeout(() => {
              longPressTimer = 0;
              suppressNextClick = true;
              openCardMenu(item, btnRef ?? null, lpStartX, lpStartY, false);
            }, 520);
          }}
          onPointerMove={(e) => {
            if (!longPressTimer || e.pointerType !== "touch") return;
            if (Math.hypot(e.clientX - lpStartX, e.clientY - lpStartY) > 10) {
              clearLongPress();
            }
          }}
          onPointerUp={clearLongPress}
          onPointerCancel={() => {
            clearLongPress();
            suppressNextClick = false;
          }}
          onPointerLeave={clearLongPress}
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
          <Show when={watched}>
            <span class={styles.watchedBadge} aria-label="Watched">
              <IconCheck size={12} />
            </span>
          </Show>
        </button>

        <div class={styles.cardMeta}>
          <span class={styles.cardTitle}>{item.name}</span>
          <Show when={item.release_info}>
            <span class={styles.cardYear}>{item.release_info}</span>
          </Show>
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
              onClick={() => {
                const next = layoutMode() === "HORIZONTAL" ? "VERTICAL" : "HORIZONTAL";
                setLayoutMode(next);
                if (next === "HORIZONTAL") setStatusFilter("ALL");
              }}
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
          <Show when={viewMode() === "SAVED" && (sourceMode() !== "LOCAL" || (state()?.custom_lists.length ?? 0) > 0)}>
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
        {/* Source switch strip matching official Nuvio Library */}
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
        </div>

        <Show when={viewMode() === "CLOUD"}>
          <DebridPanel
            mode="cloud"
            active={Boolean((props.active ?? true) && viewMode() === "CLOUD")}
          />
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

          {/* Compact sort pill row (plus source selector only when a tracker is connected) */}
          <Show when={!isCleanEmptyLocal()}>
            <div class={styles.sortBarRow}>
              <Show when={hasConnectedTracker() || sourceMode() !== "LOCAL"}>
                <NuvioDropdownChip
                  ariaLabel="Tracking source"
                  label={sourceMode()}
                  selectedKey={sourceMode()}
                  options={SOURCE_MODES.map((m) => ({ key: m, label: m }))}
                  onSelect={(val) => setSourceMode(val as LibrarySourceModeDto)}
                />
              </Show>

              <NuvioDropdownChip
                ariaLabel="Sort library"
                label={SORT_LABELS[sortOption()]}
                selectedKey={sortOption()}
                options={(
                  state()?.available_sorts ??
                  (["ADDED_DESC", "ADDED_ASC", "TITLE_ASC", "TITLE_DESC"] as const)
                ).map((opt) => ({
                  key: opt,
                  label: SORT_LABELS[opt],
                }))}
                onSelect={(val) => setSortOption(val as LibrarySortOptionDto)}
              />
            </div>
          </Show>

          {/* Status filter chips (grid mode only; shelves already group by status) */}
          <Show when={layoutMode() === "VERTICAL" && !isCleanEmptyLocal()}>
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
              <NuvioDropdownChip
                ariaLabel="Filter by type"
                label={selectedType() || `All Types (${state()?.total_count ?? 0})`}
                selectedKey={selectedType()}
                options={[
                  { key: "", label: `All Types (${state()?.total_count ?? 0})` },
                  ...(state()?.available_types ?? []).map((opt) => ({
                    key: opt.key,
                    label: `${opt.key} (${opt.count})`,
                  })),
                ]}
                onSelect={setSelectedType}
              />

              <NuvioDropdownChip
                ariaLabel="Filter by genre"
                label={selectedGenre() || "All Genres"}
                selectedKey={selectedGenre()}
                options={[
                  { key: "", label: "All Genres" },
                  ...(state()?.available_genres ?? []).map((opt) => ({
                    key: opt.key,
                    label: `${opt.key} (${opt.count})`,
                  })),
                ]}
                onSelect={setSelectedGenre}
              />

              <NuvioDropdownChip
                ariaLabel="Filter by year"
                label={selectedYear() || "All Years"}
                selectedKey={selectedYear()}
                options={[
                  { key: "", label: "All Years" },
                  ...(state()?.available_years ?? []).map((opt) => ({
                    key: opt.key,
                    label: `${opt.key} (${opt.count})`,
                  })),
                ]}
                onSelect={setSelectedYear}
              />

              <NuvioDropdownChip
                ariaLabel="Filter by watched state"
                label={
                  watchedFilter() === "WATCHED"
                    ? `Watched (${state()?.watched_counts.watched ?? 0})`
                    : watchedFilter() === "UNWATCHED"
                      ? `Unwatched (${state()?.watched_counts.unwatched ?? 0})`
                      : `All (${state()?.watched_counts.all ?? 0})`
                }
                selectedKey={watchedFilter()}
                options={[
                  { key: "ALL", label: `All (${state()?.watched_counts.all ?? 0})` },
                  { key: "WATCHED", label: `Watched (${state()?.watched_counts.watched ?? 0})` },
                  {
                    key: "UNWATCHED",
                    label: `Unwatched (${state()?.watched_counts.unwatched ?? 0})`,
                  },
                ]}
                onSelect={(val) => setWatchedFilter(val as LibraryWatchedFilterDto)}
              />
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
                              data-index={vRow.index}
                              ref={measureRow}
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
                          <h2 class={styles.shelfTitle}>{shelf.display_title}</h2>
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

      <Show when={cardMenu()}>
        {(menu) => {
          const item = () => menu().item;
          const watched = () => isItemWatched(item());
          return (
            <Portal>
              <div
                ref={menuRef}
                class={styles.contextMenu}
                role="menu"
                aria-label={`Actions for ${item().name}`}
                data-library-card-menu="true"
                style={{
                  top: `${menu().y}px`,
                  left: `${menu().x}px`,
                }}
                onKeyDown={(e) => {
                  const items = Array.from(
                    menuRef?.querySelectorAll<HTMLButtonElement>('[role^="menuitem"]') ?? [],
                  );
                  if (items.length === 0) return;
                  const idx = items.indexOf(document.activeElement as HTMLButtonElement);
                  if (e.key === "ArrowDown") {
                    e.preventDefault();
                    items[(idx + 1) % items.length]?.focus();
                  } else if (e.key === "ArrowUp") {
                    e.preventDefault();
                    items[(idx - 1 + items.length) % items.length]?.focus();
                  } else if (e.key === "Home") {
                    e.preventDefault();
                    items[0]?.focus();
                  } else if (e.key === "End") {
                    e.preventDefault();
                    items[items.length - 1]?.focus();
                  }
                }}
              >
                <button
                  type="button"
                  role="menuitem"
                  class={styles.contextMenuItem}
                  onClick={() => {
                    const target = item();
                    closeCardMenu(false);
                    router.push({
                      name: "Detail",
                      type: target.type,
                      id: target.id,
                      title: target.name,
                    });
                  }}
                >
                  <span>Open details</span>
                </button>
                <button
                  type="button"
                  role="menuitem"
                  class={styles.contextMenuItem}
                  onClick={() => {
                    const target = item();
                    closeCardMenu(true);
                    void handleToggleWatched(target);
                  }}
                >
                  <span>{watched() ? "Mark as unwatched" : "Mark as watched"}</span>
                </button>

                <div class={styles.contextMenuDivider} role="separator" />
                <span class={styles.contextMenuLabel}>Status</span>
                <For each={STATUS_TABS.filter((t) => t.value !== "ALL")}>
                  {(st) => {
                    const active = () => (item().status ?? "PLAN_TO_WATCH") === st.value;
                    return (
                      <button
                        type="button"
                        role="menuitemradio"
                        aria-checked={active()}
                        class={`${styles.contextMenuItem} ${active() ? styles.contextMenuItemActive : ""}`}
                        onClick={() => {
                          const target = item();
                          closeCardMenu(true);
                          void handleSetStatus(target, st.value as TrackingListStatusDto);
                        }}
                      >
                        <span>{st.label}</span>
                        <Show when={active()}>
                          <IconCheck size={13} />
                        </Show>
                      </button>
                    );
                  }}
                </For>

                <div class={styles.contextMenuDivider} role="separator" />
                <button
                  type="button"
                  role="menuitem"
                  class={`${styles.contextMenuItem} ${styles.contextMenuItemDanger}`}
                  onClick={() => {
                    const target = item();
                    closeCardMenu(false);
                    handleRemoveItem(target);
                  }}
                >
                  <span>Remove from Library</span>
                </button>
              </div>
            </Portal>
          );
        }}
      </Show>
    </NuvioScreen>
  );
}
