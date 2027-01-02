import { createWindowVirtualizer } from "@tanstack/solid-virtual";
import {
  createEffect,
  createMemo,
  createSignal,
  For,
  onCleanup,
  onMount,
  Show,
} from "solid-js";
import { PosterCard } from "../components/PosterCard";
import {
  LoadingArc,
  NuvioDropdownChip,
  NuvioPrimaryButton,
  NuvioScreenHeader,
  type DropdownChipOption,
} from "../components/Primitives";
import {
  discoveryIpc,
  normalizeDiscoveryError,
  stableMetaKey,
  type DiscoverCatalogOptionDto,
  type DiscoverInitDto,
  type HomeRowDto,
  type MetaPreviewDto,
  type SearchEmptyStateReason,
} from "../core/discoveryIpc";
import { IconClose } from "../core/icons";
import { getFocusState } from "../core/focus";
import { librarySourcesIpc } from "../core/librarySourcesIpc";
import { router } from "../core/router";
import styles from "./SearchScreen.module.css";

const SEARCH_DEBOUNCE_MS = 350;
const MAX_RECENT_SEARCHES = 10;
const RECENT_SEARCHES_KEY = "nuvio_recent_searches_enabled";
const RECENT_SEARCHES_EVENT = "nuvio:recent-searches-changed";

function readLocalRecentSearchesPref(): boolean | null {
  try {
    if (typeof localStorage === "undefined") return null;
    const raw = localStorage.getItem(RECENT_SEARCHES_KEY);
    if (raw === null) return null;
    return raw !== "0" && raw !== "false";
  } catch {
    return null;
  }
}

function combineRecentEnabled(backendEnabled: boolean): boolean {
  const local = readLocalRecentSearchesPref();
  return local === null ? backendEnabled : backendEnabled && local;
}

interface DropdownOption {
  key: string;
  label: string;
}

function formatTypeLabel(raw: string): string {
  const lower = raw.trim().toLowerCase();
  if (lower === "movie") return "Movies";
  if (lower === "series" || lower === "tv") return "Series";
  return raw.charAt(0).toUpperCase() + raw.slice(1);
}

function emptyMessageForReason(reason: SearchEmptyStateReason | null): {
  title: string;
  body: string;
  cta?: { label: string; onClick: () => void };
} {
  switch (reason) {
    case "no_active_addons":
      return {
        title: "No active addons",
        body: "Enable or add an addon before searching.",
        cta: {
          label: "Open Addons",
          onClick: () => router.push({ name: "Addons", title: "Addons" }),
        },
      };
    case "no_search_catalogs":
      return {
        title: "No searchable catalogs",
        body: "Your enabled addons do not support catalog search.",
      };
    case "request_failed":
      return {
        title: "Search failed",
        body: "Installed addons failed to return valid search results.",
      };
    case "no_results":
    default:
      return {
        title: "No results found",
        body: "Installed searchable catalogs did not return any matches for this query.",
      };
  }
}

function SearchSkeletonRow() {
  return (
    <div class={styles.railSkeleton} aria-hidden="true">
      <div class={styles.skeletonTitleRow}>
        <div class={`nuvio-skeleton ${styles.skeletonTitleBar}`} />
      </div>
      <div class={styles.skeletonShelfTrack}>
        <For each={Array.from({ length: 10 })}>
          {() => (
            <div class={styles.skeletonPosterCol}>
              <div class={`nuvio-skeleton ${styles.skeletonShelfCard}`} />
              <div class={`nuvio-skeleton ${styles.skeletonLabelBar}`} />
              <div class={`nuvio-skeleton ${styles.skeletonDetailBar}`} />
            </div>
          )}
        </For>
      </div>
    </div>
  );
}

function readUiScale(): number {
  if (typeof document === "undefined" || typeof window === "undefined") return 1;
  const parsed = Number.parseFloat(
    window.getComputedStyle(document.documentElement).getPropertyValue("--ui-scale"),
  );
  return Number.isFinite(parsed) && parsed > 0 ? parsed : 1;
}

const savedSearchState: { epoch: number; query: string } = { epoch: -1, query: "" };

export function SearchScreen(props: {
  active?: boolean;
  profileEpoch?: number;
  onToggleFullscreen?: () => void;
}) {
  const epoch = props.profileEpoch ?? 0;
  if (savedSearchState.epoch !== epoch) {
    savedSearchState.epoch = epoch;
    savedSearchState.query = "";
  }
  let inputRef: HTMLInputElement | undefined;
  const [discoverGridEl, setDiscoverGridEl] = createSignal<HTMLDivElement | null>(null);
  const [searchListEl, setSearchListEl] = createSignal<HTMLDivElement | null>(null);
  const [sentinelEl, setSentinelEl] = createSignal<HTMLDivElement | null>(null);
  let debounceTimer = 0;
  let activeReqId: number | null = null;
  let searchSeq = 0;
  let discoverSeq = 0;
  let membershipSeq = 0;
  let loadMoreInFlight = false;
  let alive = true;
  let backendRecentEnabled = true;

  const [query, setQuery] = createSignal(savedSearchState.query);
  createEffect(() => {
    if ((props.profileEpoch ?? 0) !== savedSearchState.epoch) return;
    savedSearchState.query = query();
  });
  const [isSearchFocused, setIsSearchFocused] = createSignal(false);
  const [recent, setRecent] = createSignal<string[]>([]);
  const [recentEnabled, setRecentEnabled] = createSignal(combineRecentEnabled(true));
  const [discoverInit, setDiscoverInit] = createSignal<DiscoverInitDto | null>(null);
  const [selectedType, setSelectedType] = createSignal<string | null>(null);
  const [selectedCatalogKey, setSelectedCatalogKey] = createSignal<string | null>(null);
  const [selectedGenre, setSelectedGenre] = createSignal<string | null>(null);

  const [discoverItems, setDiscoverItems] = createSignal<MetaPreviewDto[]>([]);
  const [discoverNextSkip, setDiscoverNextSkip] = createSignal<number | null>(null);
  const [discoverExhausted, setDiscoverExhausted] = createSignal(false);
  const [discoverLoading, setDiscoverLoading] = createSignal(false);
  const [discoverLoadingMore, setDiscoverLoadingMore] = createSignal(false);
  const [discoverError, setDiscoverError] = createSignal<string | null>(null);

  const [searchSlots, setSearchSlots] = createSignal<Map<number, HomeRowDto>>(new Map());
  const [searchLoading, setSearchLoading] = createSignal(false);
  const [searchEmptyReason, setSearchEmptyReason] = createSignal<SearchEmptyStateReason | null>(
    null,
  );
  const [searchError, setSearchError] = createSignal<string | null>(null);
  const [retryTick, setRetryTick] = createSignal(0);
  const [librarySet, setLibrarySet] = createSignal<Set<string>>(new Set());
  const [watchedSet, setWatchedSet] = createSignal<Set<string>>(new Set());
  const [uiScale, setUiScale] = createSignal(readUiScale());
  const [discoverCols, setDiscoverCols] = createSignal(5);
  const [discoverScrollMargin, setDiscoverScrollMargin] = createSignal(0);
  const [searchScrollMargin, setSearchScrollMargin] = createSignal(0);

  const measureLayout = () => {
    if (props.active === false) return;
    const scale = readUiScale();
    setUiScale(scale);
    const dg = discoverGridEl();
    if (dg && dg.isConnected && dg.ownerDocument.defaultView) {
      const rect = dg.getBoundingClientRect();
      if (rect.width > 0) {
        const minCardPx = 168 * scale;
        const gapPx = 12 * scale;
        setDiscoverCols(Math.max(1, Math.floor((rect.width + gapPx) / (minCardPx + gapPx))));
      }
      if (rect.width > 0 || rect.height > 0) {
        const next = Math.max(0, Math.round(rect.top + window.scrollY));
        setDiscoverScrollMargin((prev) => (Math.abs(prev - next) > 1 ? next : prev));
      }
    }
    const sl = searchListEl();
    if (sl && sl.isConnected && sl.ownerDocument.defaultView) {
      const rect = sl.getBoundingClientRect();
      if (rect.width > 0 || rect.height > 0) {
        const next = Math.max(0, Math.round(rect.top + window.scrollY));
        setSearchScrollMargin((prev) => (Math.abs(prev - next) > 1 ? next : prev));
      }
    }
  };

  const refreshMembership = async () => {
    const seq = ++membershipSeq;
    try {
      const res = await librarySourcesIpc.libraryGetState({ source_mode: "LOCAL" });
      if (!alive || seq !== membershipSeq) return;
      setLibrarySet(new Set(res.items.map((it) => stableMetaKey(it.type, it.id))));
      setWatchedSet(new Set(res.watched_keys ?? []));
    } catch (err) {
      console.debug("SearchScreen membership refresh failed:", normalizeDiscoveryError(err));
    }
  };

  const handleCardLibraryChange = (item: MetaPreviewDto, inLibrary: boolean) => {
    ++membershipSeq;
    const key = stableMetaKey(item.type, item.id);
    setLibrarySet((prev) => {
      const next = new Set(prev);
      if (inLibrary) next.add(key);
      else next.delete(key);
      return next;
    });
  };

  const handleCardWatchedChange = (item: MetaPreviewDto, watched: boolean) => {
    ++membershipSeq;
    const key = stableMetaKey(item.type, item.id);
    setWatchedSet((prev) => {
      const next = new Set(prev);
      if (watched) next.add(key);
      else next.delete(key);
      return next;
    });
  };

  createEffect(() => {
    if (props.active !== false) {
      void refreshMembership();
    }
  });

  const cancelActiveSearch = () => {
    if (activeReqId != null) {
      const id = activeReqId;
      activeReqId = null;
      void discoveryIpc.searchCancel(id).catch(() => {
        // Best-effort cancellation.
      });
    }
  };

  const loadDiscoverQuery = async (
    type: string | null,
    catalogKey: string | null,
    genre: string | null,
  ) => {
    const seq = ++discoverSeq;
    loadMoreInFlight = false;
    setDiscoverLoading(true);
    setDiscoverLoadingMore(false);
    setDiscoverError(null);
    setDiscoverExhausted(false);
    setDiscoverNextSkip(null);
    try {
      const res = await discoveryIpc.discoverQuery({
        content_type: type,
        catalog_key: catalogKey,
        genre,
        skip: 0,
      });
      if (!alive || seq !== discoverSeq) return;
      setDiscoverItems(res.items);
      setDiscoverNextSkip(res.next_skip);
      setDiscoverExhausted(res.exhausted);
      setDiscoverLoading(false);
    } catch (err) {
      if (!alive || seq !== discoverSeq) return;
      setDiscoverError(normalizeDiscoveryError(err));
      setDiscoverLoading(false);
    }
  };

  const loadMoreDiscover = async () => {
    const skip = discoverNextSkip();
    if (
      query().trim().length > 0 ||
      discoverLoading() ||
      discoverExhausted() ||
      skip == null ||
      loadMoreInFlight
    ) {
      return;
    }
    loadMoreInFlight = true;
    const seq = discoverSeq;
    setDiscoverLoadingMore(true);
    try {
      const res = await discoveryIpc.discoverQuery({
        content_type: selectedType(),
        catalog_key: selectedCatalogKey(),
        genre: selectedGenre(),
        skip,
      });
      if (!alive || seq !== discoverSeq) return;
      const seen = new Set(discoverItems().map((it) => stableMetaKey(it.type, it.id)));
      const merged = [...discoverItems()];
      let added = 0;
      for (const candidate of res.items) {
        const k = stableMetaKey(candidate.type, candidate.id);
        if (!seen.has(k)) {
          seen.add(k);
          merged.push(candidate);
          added += 1;
        }
      }
      setDiscoverItems(merged);
      setDiscoverNextSkip(added === 0 ? null : res.next_skip);
      setDiscoverExhausted(res.exhausted || added === 0);
    } catch (err) {
      if (!alive || seq !== discoverSeq) return;
      setDiscoverError(normalizeDiscoveryError(err));
    } finally {
      loadMoreInFlight = false;
      if (alive) setDiscoverLoadingMore(false);
    }
  };

  const runDiscoverInit = () => {
    const initSeq = ++discoverSeq;
    setDiscoverLoading(true);
    setDiscoverError(null);
    void discoveryIpc
      .discoverInit()
      .then((res) => {
        if (!alive || initSeq !== discoverSeq) return;
        setDiscoverInit(res);
        setSelectedType(res.selected_type);
        setSelectedCatalogKey(res.selected_catalog_key);
        setSelectedGenre(res.selected_genre);
        setRecent(res.recent_searches.slice(0, MAX_RECENT_SEARCHES));
        backendRecentEnabled = res.recent_searches_enabled;
        setRecentEnabled(combineRecentEnabled(backendRecentEnabled));
        void loadDiscoverQuery(
          res.selected_type,
          res.selected_catalog_key,
          res.selected_genre,
        );
      })
      .catch((err) => {
        if (!alive || initSeq !== discoverSeq) return;
        setDiscoverError(normalizeDiscoveryError(err));
        setDiscoverLoading(false);
      });
  };

  onMount(() => {
    if (!getFocusState().isControllerActive) {
      queueMicrotask(() => inputRef?.focus());
    }
    runDiscoverInit();

    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        inputRef?.focus();
        inputRef?.select();
      }
    };

    const onScroll = () => {
      if (query().trim().length > 0) return;
      const docHeight = document.documentElement.scrollHeight;
      const viewBottom = window.scrollY + window.innerHeight;
      if (docHeight - viewBottom <= 900) {
        void loadMoreDiscover();
      }
    };

    const onRecentPrefChanged = () => {
      setRecentEnabled(combineRecentEnabled(backendRecentEnabled));
    };

    const onStorage = (e: StorageEvent) => {
      if (e.key === RECENT_SEARCHES_KEY || e.key === null) {
        onRecentPrefChanged();
      }
    };

    window.addEventListener("keydown", onKeyDown);
    window.addEventListener("resize", measureLayout, { passive: true });
    window.addEventListener("scroll", onScroll, { passive: true });
    window.addEventListener(RECENT_SEARCHES_EVENT, onRecentPrefChanged);
    window.addEventListener("storage", onStorage);
    onCleanup(() => {
      alive = false;
      if (debounceTimer) window.clearTimeout(debounceTimer);
      cancelActiveSearch();
      window.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("resize", measureLayout);
      window.removeEventListener("scroll", onScroll);
      window.removeEventListener(RECENT_SEARCHES_EVENT, onRecentPrefChanged);
      window.removeEventListener("storage", onStorage);
    });
  });

  createEffect(() => {
    const dg = discoverGridEl();
    const sl = searchListEl();
    const targets = new Set<Element>();
    if (dg) {
      targets.add(dg);
      if (dg.parentElement) targets.add(dg.parentElement);
    }
    if (sl) {
      targets.add(sl);
      if (sl.parentElement) targets.add(sl.parentElement);
    }
    if (targets.size === 0 || typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(measureLayout);
    for (const target of targets) ro.observe(target);
    onCleanup(() => ro.disconnect());
  });

  createEffect(() => {
    const el = sentinelEl();
    if (!el || typeof IntersectionObserver === "undefined") return;
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((e) => e.isIntersecting)) {
          void loadMoreDiscover();
        }
      },
      { rootMargin: "600px" },
    );
    observer.observe(el);
    onCleanup(() => observer.disconnect());
  });

  const catalogsForType = createMemo<DiscoverCatalogOptionDto[]>(() => {
    const all = discoverInit()?.catalogs ?? [];
    const t = selectedType();
    if (!t) return all;
    return all.filter((c) => c.content_type === t);
  });

  const activeCatalog = createMemo<DiscoverCatalogOptionDto | null>(() => {
    const list = catalogsForType();
    const key = selectedCatalogKey();
    return list.find((c) => c.key === key) ?? list[0] ?? null;
  });

  const genreDropdownOptions = createMemo<DropdownChipOption[]>(() => {
    const opts: DropdownChipOption[] = [];
    if (!activeCatalog()?.genre_required) {
      opts.push({ key: "", label: "All Genres" });
    }
    for (const g of activeCatalog()?.genre_options ?? []) {
      opts.push({ key: g, label: g });
    }
    return opts;
  });

  createEffect(() => {
    void retryTick();
    const q = query().trim();
    if (debounceTimer) {
      window.clearTimeout(debounceTimer);
      debounceTimer = 0;
    }
    cancelActiveSearch();
    if (!q) {
      setSearchSlots(new Map());
      setSearchLoading(false);
      setSearchEmptyReason(null);
      setSearchError(null);
      void discoveryIpc
        .searchHistoryGet()
        .then((hist) => {
          if (alive) setRecent(hist.slice(0, MAX_RECENT_SEARCHES));
        })
        .catch(() => {
          // Keep existing history on transient error.
        });
      return;
    }

    const seq = ++searchSeq;
    setSearchLoading(true);
    setSearchError(null);
    setSearchEmptyReason(null);
    setSearchSlots(new Map());

    debounceTimer = window.setTimeout(() => {
      void discoveryIpc
        .searchStart(q, (event) => {
          if (!alive || seq !== searchSeq) return;
          if (activeReqId != null && event.req_id !== activeReqId) return;
          if (event.section) {
            setSearchSlots((prev) => {
              const next = new Map(prev);
              next.set(event.index, event.section!);
              return next;
            });
          }
          if (event.done) {
            setSearchLoading(false);
            if (event.empty_state_reason) setSearchEmptyReason(event.empty_state_reason);
            if (event.error_message) setSearchError(event.error_message);
          }
        })
        .then((started) => {
          if (!alive || seq !== searchSeq) {
            void discoveryIpc.searchCancel(started.req_id).catch((err) => {
              console.warn("searchCancel failed for stale request:", normalizeDiscoveryError(err));
            });
            return;
          }
          activeReqId = started.req_id;
          if (started.empty_state_reason) {
            setSearchEmptyReason(started.empty_state_reason);
            setSearchLoading(false);
          }
        })
        .catch((err) => {
          if (!alive || seq !== searchSeq) return;
          setSearchError(normalizeDiscoveryError(err));
          setSearchEmptyReason("request_failed");
          setSearchLoading(false);
        });
    }, SEARCH_DEBOUNCE_MS);
  });

  const orderedSections = createMemo<HomeRowDto[]>(() => {
    const entries = [...searchSlots().entries()].sort((a, b) => a[0] - b[0]);
    return entries.map(([, row]) => row);
  });

  const isBlankQuery = () => query().trim().length === 0;

  const discoverRows = createMemo(() => {
    const items = discoverItems();
    const cols = discoverCols();
    const rows: Array<{ startIdx: number; items: MetaPreviewDto[] }> = [];
    for (let i = 0; i < items.length; i += cols) {
      rows.push({ startIdx: i, items: items.slice(i, i + cols) });
    }
    return rows;
  });

  const discoverVirtualizer = createWindowVirtualizer({
    get count() {
      return discoverRows().length;
    },
    get enabled() {
      return isBlankQuery() && !discoverLoading() && discoverRows().length > 0;
    },
    get scrollMargin() {
      return discoverScrollMargin();
    },
    getItemKey: (index) => {
      const first = discoverRows()[index]?.items[0];
      return first ? `${discoverCols()}:${stableMetaKey(first.type, first.id)}` : `discover-empty-${index}`;
    },
    estimateSize: () => Math.round(332 * uiScale()),
    overscan: 3,
  });

  const searchVirtualizer = createWindowVirtualizer({
    get count() {
      return orderedSections().length;
    },
    get enabled() {
      return !isBlankQuery() && orderedSections().length > 0;
    },
    get scrollMargin() {
      return searchScrollMargin();
    },
    getItemKey: (index) => orderedSections()[index]?.key ?? index,
    estimateSize: () => Math.round(376 * uiScale()),
    overscan: 2,
  });

  createEffect(() => {
    void uiScale();
    void discoverCols();
    void discoverRows().length;
    const first = discoverRows()[0]?.items[0];
    void (first ? stableMetaKey(first.type, first.id) : "");
    queueMicrotask(() => {
      if (alive && props.active !== false && isBlankQuery() && !discoverLoading() && discoverRows().length > 0) {
        discoverVirtualizer.measure();
      }
    });
  });

  createEffect(() => {
    void uiScale();
    void orderedSections().map((s) => s.key).join("|");
    queueMicrotask(() => {
      if (alive && props.active !== false && !isBlankQuery() && orderedSections().length > 0) {
        searchVirtualizer.measure();
      }
    });
  });

  const measureDiscoverRow = (el: HTMLDivElement) => {
    if (el.isConnected) discoverVirtualizer.measureElement(el);
    else queueMicrotask(() => { if (alive && el.isConnected) discoverVirtualizer.measureElement(el); });
  };

  const measureSearchRow = (el: HTMLDivElement) => {
    if (el.isConnected) searchVirtualizer.measureElement(el);
    else queueMicrotask(() => { if (alive && el.isConnected) searchVirtualizer.measureElement(el); });
  };

  createEffect(() => {
    void props.active;
    void isBlankQuery();
    void isSearchFocused();
    void recentEnabled();
    void recent().length;
    void discoverLoading();
    void discoverItems().length;
    void discoverError();
    void searchLoading();
    void searchError();
    void orderedSections().length;
    queueMicrotask(measureLayout);
  });

  const openDetails = (item: MetaPreviewDto) => {
    router.push({
      name: "Detail",
      type: item.type,
      id: item.id,
      title: item.name,
    });
  };

  const handleTypeChange = (nextType: string) => {
    setSelectedType(nextType);
    const matching = (discoverInit()?.catalogs ?? []).filter(
      (c) => c.content_type === nextType,
    );
    const nextCat = matching[0] ?? null;
    const nextGenre = nextCat?.genre_required ? nextCat.genre_options[0] ?? null : null;
    setSelectedCatalogKey(nextCat?.key ?? null);
    setSelectedGenre(nextGenre);
    void loadDiscoverQuery(nextType, nextCat?.key ?? null, nextGenre);
  };

  const handleCatalogChange = (nextKey: string) => {
    setSelectedCatalogKey(nextKey);
    const nextCat = catalogsForType().find((c) => c.key === nextKey) ?? null;
    const nextGenre = nextCat?.genre_required ? nextCat.genre_options[0] ?? null : null;
    setSelectedGenre(nextGenre);
    void loadDiscoverQuery(selectedType(), nextKey, nextGenre);
  };

  const handleGenreChange = (nextGenre: string) => {
    const normalized = nextGenre || null;
    setSelectedGenre(normalized);
    void loadDiscoverQuery(selectedType(), selectedCatalogKey(), normalized);
  };

  const removeRecent = async (q: string) => {
    try {
      const next = await discoveryIpc.searchHistoryRemove(q);
      if (alive) setRecent(next.slice(0, MAX_RECENT_SEARCHES));
    } catch {
      // Keep UI responsive.
    }
  };

  const retrySearch = () => {
    if (!query().trim()) return;
    setSearchError(null);
    setSearchEmptyReason(null);
    setSearchLoading(true);
    setRetryTick((n) => n + 1);
  };

  const retryDiscover = () => {
    setDiscoverError(null);
    if (!discoverInit()) {
      runDiscoverInit();
      return;
    }
    void loadDiscoverQuery(selectedType(), selectedCatalogKey(), selectedGenre());
  };

  return (
    <section class={styles.screen}>
      <div class={styles.stickyHeader}>
        <NuvioScreenHeader
          title="Search"
          onToggleFullscreen={props.onToggleFullscreen}
          class={styles.screenHeader}
        />
        <div class={styles.inputFieldWrap}>
          <input
            ref={inputRef}
            type="search"
            dir="auto"
            class={styles.inputField}
            data-focus-id="search_input_field"
            placeholder="Search movies, shows..."
            aria-label="Search titles"
            value={query()}
            onFocus={() => setIsSearchFocused(true)}
            onBlur={() => setIsSearchFocused(false)}
            onInput={(e) => setQuery(e.currentTarget.value)}
          />
          <Show when={query().length > 0}>
            <button
              type="button"
              class={styles.clearBtn}
              aria-label="Clear search"
              onMouseDown={(e) => e.preventDefault()}
              onClick={() => {
                setQuery("");
                inputRef?.focus();
              }}
            >
              <IconClose size={20} />
            </button>
          </Show>
        </div>
      </div>

      <Show when={isBlankQuery()}>
        <Show when={isSearchFocused() && recentEnabled() && recent().length > 0}>
          <div class={styles.recentSection}>
            <span class={styles.recentHeading}>Recent searches</span>
            <For each={recent()}>
              {(term) => (
                <div class={styles.recentRow}>
                  <button
                    type="button"
                    class={styles.recentQueryBtn}
                    onMouseDown={(e) => e.preventDefault()}
                    onClick={() => setQuery(term)}
                  >
                    {term}
                  </button>
                  <button
                    type="button"
                    class={styles.recentRemoveBtn}
                    aria-label={`Remove ${term}`}
                    onMouseDown={(e) => e.preventDefault()}
                    onClick={() => void removeRecent(term)}
                  >
                    <IconClose size={20} />
                  </button>
                </div>
              )}
            </For>
          </div>
        </Show>

        {/* Exact upstream SearchDiscoverContent.kt stacked order: header -> filter row -> context line */}
        <div class={styles.discoverHeaderBlock}>
          <h2 class={styles.discoverTitle}>Discover</h2>
          <div class={styles.discoverFilters} data-focus-group="discover-filters">
            <NuvioDropdownChip
              focusId="discover-type"
              ariaLabel="Filter by type"
              label={selectedType() ? formatTypeLabel(selectedType()!) : "Type"}
              selectedKey={selectedType() ?? ""}
              options={(discoverInit()?.types ?? []).map((t) => ({
                key: t,
                label: formatTypeLabel(t),
              }))}
              disabled={(discoverInit()?.types.length ?? 0) === 0}
              onSelect={handleTypeChange}
            />
            <NuvioDropdownChip
              focusId="discover-catalog"
              ariaLabel="Filter by catalog"
              label={activeCatalog()?.catalog_name ?? "Catalog"}
              selectedKey={selectedCatalogKey() ?? ""}
              options={catalogsForType().map((c) => ({
                key: c.key,
                label: c.catalog_name,
              }))}
              disabled={catalogsForType().length === 0}
              onSelect={handleCatalogChange}
            />
            <NuvioDropdownChip
              focusId="discover-genre"
              ariaLabel="Filter by genre"
              label={selectedGenre() ?? "All Genres"}
              selectedKey={selectedGenre() ?? ""}
              options={genreDropdownOptions()}
              disabled={
                genreDropdownOptions().length <= 1 && !activeCatalog()?.genre_required
              }
              onSelect={handleGenreChange}
            />
          </div>
          <Show when={activeCatalog()}>
            {(cat) => (
              <p class={styles.discoverContext}>
                {cat().addon_name} · {formatTypeLabel(cat().content_type)}
              </p>
            )}
          </Show>
        </div>

        <Show when={discoverError() && discoverItems().length > 0}>
          {(msg) => (
            <div class={styles.errorBanner} role="alert">
              {msg()}
            </div>
          )}
        </Show>

        <Show
          when={!discoverLoading()}
          fallback={
            <div class={styles.grid} aria-hidden="true">
              <For each={Array.from({ length: 14 })}>
                {() => (
                  <div class={styles.skeletonGridCol}>
                    <div class={`nuvio-skeleton ${styles.skeletonCard}`} />
                    <div class={`nuvio-skeleton ${styles.skeletonLabelBar}`} />
                    <div class={`nuvio-skeleton ${styles.skeletonDetailBar}`} />
                  </div>
                )}
              </For>
            </div>
          }
        >
          <Show
            when={discoverItems().length > 0}
            fallback={
              <div class={styles.stateCard}>
                <h2 class={styles.stateTitle}>
                  {discoverError() ? "Could not load discover" : "No titles found"}
                </h2>
                <p class={styles.stateBody}>
                  {discoverError() ??
                    "The selected catalog and filters did not return any items."}
                </p>
                <Show when={discoverError()}>
                  <div class={styles.stateAction}>
                    <NuvioPrimaryButton onClick={retryDiscover}>Retry</NuvioPrimaryButton>
                  </div>
                </Show>
              </div>
            }
          >
            <div
              ref={(el) => {
                setDiscoverGridEl(el);
                queueMicrotask(measureLayout);
              }}
              class={styles.virtualList}
              data-focus-group="discover-grid"
              style={{ height: `${discoverVirtualizer.getTotalSize()}px` }}
            >
              <For each={discoverVirtualizer.getVirtualItems()}>
                {(vRow) => {
                  const row = () => discoverRows()[vRow.index];
                  return (
                    <Show when={row()}>
                      {(r) => (
                        <div
                          data-index={vRow.index}
                          ref={measureDiscoverRow}
                          class={styles.virtualGridRow}
                          style={{
                            transform: `translateY(${vRow.start - discoverScrollMargin()}px)`,
                            "grid-template-columns": `repeat(${discoverCols()}, minmax(0, 1fr))`,
                          }}
                        >
                          <For each={r().items}>
                            {(item, idx) => {
                              const key = () => stableMetaKey(item.type, item.id);
                              return (
                                <PosterCard
                                  item={item}
                                  variant="grid"
                                  hoverPreviewEnabled
                                  inLibrary={librarySet().has(key())}
                                  watched={watchedSet().has(key())}
                                  focusId={`discover-item-${r().startIdx + idx()}`}
                                  onOpenDetails={openDetails}
                                  onLibraryChange={handleCardLibraryChange}
                                  onWatchedChange={handleCardWatchedChange}
                                />
                              );
                            }}
                          </For>
                        </div>
                      )}
                    </Show>
                  );
                }}
              </For>
            </div>
          </Show>

          <div ref={(el) => setSentinelEl(el)} class={styles.discoverFooter}>
            <Show when={discoverLoadingMore()}>
              <LoadingArc size={22} />
            </Show>
          </div>
        </Show>
      </Show>

      <Show when={!isBlankQuery()}>
        <Show when={searchError() && orderedSections().length > 0}>
          {(msg) => (
            <div class={styles.errorBanner} role="alert">
              {msg()}
            </div>
          )}
        </Show>

        <Show when={searchLoading() && orderedSections().length === 0}>
          <div class={styles.skeletonStack}>
            <SearchSkeletonRow />
            <SearchSkeletonRow />
          </div>
        </Show>

        <Show when={orderedSections().length > 0}>
          <div
            ref={(el) => {
              setSearchListEl(el);
              queueMicrotask(measureLayout);
            }}
            class={styles.virtualList}
            style={{ height: `${searchVirtualizer.getTotalSize()}px` }}
          >
            <For each={searchVirtualizer.getVirtualItems()}>
              {(vRow) => {
                const section = () => orderedSections()[vRow.index];
                return (
                  <Show when={section()}>
                    {(sec) => (
                      <div
                        data-index={vRow.index}
                        ref={measureSearchRow}
                        class={styles.virtualSearchRow}
                        style={{
                          transform: `translateY(${vRow.start - searchScrollMargin()}px)`,
                        }}
                      >
                        <section class={styles.searchSection} aria-label={sec().title}>
                          <h2 class={styles.sectionTitle}>{sec().title}</h2>
                          <div class={styles.shelfTrack} data-focus-group={`search-${sec().key}`}>
                            <For each={sec().items}>
                              {(item, idx) => {
                                const key = () => stableMetaKey(item.type, item.id);
                                return (
                                  <PosterCard
                                    item={item}
                                    variant="shelf"
                                    widthPx={176}
                                    hoverPreviewEnabled
                                    inLibrary={librarySet().has(key())}
                                    watched={watchedSet().has(key())}
                                    focusId={`search-${sec().key}-${idx()}`}
                                    onOpenDetails={openDetails}
                                    onLibraryChange={handleCardLibraryChange}
                                    onWatchedChange={handleCardWatchedChange}
                                  />
                                );
                              }}
                            </For>
                          </div>
                        </section>
                      </div>
                    )}
                  </Show>
                );
              }}
            </For>
          </div>
        </Show>

        <Show when={searchLoading() && orderedSections().length > 0}>
          <SearchSkeletonRow />
        </Show>

        <Show when={!searchLoading() && orderedSections().length === 0}>
          {(() => {
            const reason = searchEmptyReason();
            const info = emptyMessageForReason(reason);
            const body =
              reason === "request_failed" && searchError() ? searchError()! : info.body;
            return (
              <div class={styles.stateCard}>
                <h2 class={styles.stateTitle}>{info.title}</h2>
                <p class={styles.stateBody}>{body}</p>
                <Show when={reason === "request_failed"}>
                  <div class={styles.stateAction}>
                    <NuvioPrimaryButton onClick={retrySearch}>Retry</NuvioPrimaryButton>
                  </div>
                </Show>
                <Show when={reason !== "request_failed" && info.cta}>
                  {(cta) => (
                    <div class={styles.stateAction}>
                      <NuvioPrimaryButton onClick={cta().onClick}>
                        {cta().label}
                      </NuvioPrimaryButton>
                    </div>
                  )}
                </Show>
              </div>
            );
          })()}
        </Show>
      </Show>
    </section>
  );
}
