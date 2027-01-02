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
import { LoadingArc, primitiveStyles, Skeleton } from "../components/Primitives";
import {
  discoveryIpc,
  normalizeDiscoveryError,
  stableMetaKey,
  type CatalogPageDto,
  type CatalogTargetDto,
  type MetaPreviewDto,
} from "../core/discoveryIpc";
import { IconBack } from "../core/icons";
import { librarySourcesIpc } from "../core/librarySourcesIpc";
import { router } from "../core/router";
import styles from "./CatalogScreen.module.css";

function readUiScale(): number {
  if (typeof document === "undefined" || typeof window === "undefined") return 1;
  const parsed = Number.parseFloat(
    window.getComputedStyle(document.documentElement).getPropertyValue("--ui-scale"),
  );
  return Number.isFinite(parsed) && parsed > 0 ? parsed : 1;
}

export function CatalogScreen(props: {
  launchId: number;
  title: string;
  subtitle?: string;
  target?: CatalogTargetDto;
  landscape?: boolean;
}) {
  let reqSeq = 0;
  let membershipSeq = 0;
  let alive = true;
  let loadMoreInFlight = false;
  let scrollSaveTimer = 0;
  const [sentinelEl, setSentinelEl] = createSignal<HTMLDivElement | null>(null);
  const [gridEl, setGridEl] = createSignal<HTMLDivElement | null>(null);
  const [page, setPage] = createSignal<CatalogPageDto | null>(null);
  const [items, setItems] = createSignal<MetaPreviewDto[]>([]);
  const [loading, setLoading] = createSignal(true);
  const [loadingMore, setLoadingMore] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [watchedSet, setWatchedSet] = createSignal<Set<string>>(new Set());
  const [librarySet, setLibrarySet] = createSignal<Set<string>>(new Set());
  const [uiScale, setUiScale] = createSignal(readUiScale());
  const [gridCols, setGridCols] = createSignal(5);
  const [scrollMargin, setScrollMargin] = createSignal(0);

  const measureGrid = () => {
    const scale = readUiScale();
    setUiScale(scale);
    const el = gridEl();
    if (!el || !el.isConnected || !el.ownerDocument.defaultView) {
      const w = typeof window !== "undefined" ? Math.max(320, window.innerWidth - 56) : 1024;
      const cellPx = (props.landscape ? 288 : 176) * scale;
      const gapPx = 12 * scale;
      setGridCols(Math.max(1, Math.floor((w + gapPx) / (cellPx + gapPx))));
      return;
    }
    const rect = el.getBoundingClientRect();
    if (rect.width > 0) {
      const cellPx = (props.landscape ? 288 : 176) * scale;
      const gapPx = 12 * scale;
      setGridCols(Math.max(1, Math.floor((rect.width + gapPx) / (cellPx + gapPx))));
    }
    if (rect.width > 0 || rect.height > 0) {
      const next = Math.max(0, Math.round(rect.top + window.scrollY));
      setScrollMargin((prev) => (Math.abs(prev - next) > 1 ? next : prev));
    }
  };

  const gridRows = createMemo(() => {
    const list = items();
    const cols = gridCols();
    const rows: Array<{ startIdx: number; items: MetaPreviewDto[] }> = [];
    for (let i = 0; i < list.length; i += cols) {
      rows.push({ startIdx: i, items: list.slice(i, i + cols) });
    }
    return rows;
  });

  const rowVirtualizer = createWindowVirtualizer({
    get count() {
      return gridRows().length;
    },
    get enabled() {
      return !loading() && gridRows().length > 0;
    },
    get scrollMargin() {
      return scrollMargin();
    },
    getItemKey: (index) => {
      const first = gridRows()[index]?.items[0];
      return first
        ? `${gridCols()}:${props.landscape ? "l" : "p"}:${stableMetaKey(first.type, first.id)}`
        : `catalog-empty-${index}`;
    },
    estimateSize: () => Math.round((props.landscape ? 186 : 332) * uiScale()),
    overscan: 3,
  });

  createEffect(() => {
    void uiScale();
    void gridCols();
    void props.landscape;
    void gridRows().length;
    const firstKey = gridRows()[0]?.items[0];
    void (firstKey ? stableMetaKey(firstKey.type, firstKey.id) : "");
    queueMicrotask(() => {
      if (alive && !loading() && gridRows().length > 0) {
        rowVirtualizer.measure();
      }
    });
  });

  const measureRow = (el: HTMLDivElement) => {
    if (el.isConnected) {
      rowVirtualizer.measureElement(el);
    } else {
      queueMicrotask(() => {
        if (alive && el.isConnected) rowVirtualizer.measureElement(el);
      });
    }
  };

  const defaultTarget = (): CatalogTargetDto =>
    props.target ?? {
      kind: "addon",
      manifest_url: "",
      content_type: "movie",
      catalog_id: "top",
      genre: null,
      supports_pagination: true,
    };

  const openCatalog = async () => {
    const seq = ++reqSeq;
    setLoading(true);
    setError(null);
    try {
      const res = await discoveryIpc.catalogOpen({
        launch_id: props.launchId,
        title: props.title,
        subtitle: props.subtitle,
        target: defaultTarget(),
        genre: null,
        sort: null,
      });
      if (!alive || seq !== reqSeq) return;
      setPage(res);
      setItems(res.items);
      setLoading(false);
      if (res.saved_scroll_offset > 0) {
        queueMicrotask(() => {
          measureGrid();
          window.scrollTo({ top: res.saved_scroll_offset, behavior: "auto" });
        });
      }
    } catch (err) {
      if (!alive || seq !== reqSeq) return;
      setError(normalizeDiscoveryError(err));
      setLoading(false);
    }
  };

  const triggerLoadMore = async () => {
    const cur = page();
    if (!cur || cur.exhausted || cur.next_skip == null || loadMoreInFlight) return;
    loadMoreInFlight = true;
    const seq = reqSeq;
    setLoadingMore(true);
    try {
      const next = await discoveryIpc.catalogLoadMore(props.launchId);
      if (!alive || seq !== reqSeq) return;
      const seen = new Set(items().map((i) => stableMetaKey(i.type, i.id)));
      const merged = [...items()];
      for (const candidate of next.items) {
        const k = stableMetaKey(candidate.type, candidate.id);
        if (!seen.has(k)) {
          seen.add(k);
          merged.push(candidate);
        }
      }
      setItems(merged);
      setPage(next);
    } catch (err) {
      if (!alive || seq !== reqSeq) return;
      setError(normalizeDiscoveryError(err));
    } finally {
      loadMoreInFlight = false;
      if (alive) setLoadingMore(false);
    }
  };

  const refreshMembership = async () => {
    const seq = ++membershipSeq;
    try {
      const res = await librarySourcesIpc.libraryGetState({ source_mode: "LOCAL" });
      if (!alive || seq !== membershipSeq) return;
      setLibrarySet(new Set(res.items.map((it) => stableMetaKey(it.type, it.id))));
      setWatchedSet(new Set(res.watched_keys ?? []));
    } catch {
      // Non-fatal: catalog cards remain browsable without membership badges.
    }
  };

  createEffect(() => {
    void props.launchId;
    void openCatalog();
    void refreshMembership();
  });

  createEffect(() => {
    void props.landscape;
    void loading();
    void items().length;
    void error();
    queueMicrotask(measureGrid);
  });

  createEffect(() => {
    const el = sentinelEl();
    if (!el || typeof IntersectionObserver === "undefined") return;
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((e) => e.isIntersecting)) {
          void triggerLoadMore();
        }
      },
      { rootMargin: "600px" },
    );
    observer.observe(el);
    onCleanup(() => observer.disconnect());
  });

  createEffect(() => {
    const el = gridEl();
    if (!el || typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(measureGrid);
    ro.observe(el);
    onCleanup(() => ro.disconnect());
  });

  onMount(() => {
    measureGrid();

    const saveScroll = (launchId: number, offset: number) => {
      void discoveryIpc.catalogSaveScroll(launchId, offset).catch(() => {});
    };

    const onScroll = () => {
      const activeLaunchId = props.launchId;
      if (scrollSaveTimer) window.clearTimeout(scrollSaveTimer);
      scrollSaveTimer = window.setTimeout(() => {
        if (!alive) return;
        saveScroll(activeLaunchId, Math.round(window.scrollY));
      }, 180);

      const total = items().length;
      const cur = page();
      if (!cur || cur.exhausted || cur.next_skip == null || total === 0) return;
      const cols = gridCols();
      const thresholdItems = Math.max(18, cols * 3);
      const docHeight = document.documentElement.scrollHeight;
      const viewBottom = window.scrollY + window.innerHeight;
      const estItemHeight = (props.landscape ? 186 : 332) * uiScale();
      const rowsRemaining = Math.max(0, (docHeight - viewBottom) / estItemHeight);
      if (rowsRemaining * cols <= thresholdItems) {
        void triggerLoadMore();
      }
    };

    window.addEventListener("resize", measureGrid, { passive: true });
    window.addEventListener("scroll", onScroll, { passive: true });
    onCleanup(() => {
      alive = false;
      if (scrollSaveTimer) window.clearTimeout(scrollSaveTimer);
      saveScroll(props.launchId, Math.round(window.scrollY));
      window.removeEventListener("resize", measureGrid);
      window.removeEventListener("scroll", onScroll);
    });
  });

  const openDetails = (item: MetaPreviewDto) => {
    router.push({
      name: "Detail",
      type: item.type,
      id: item.id,
      title: item.name,
    });
  };

  return (
    <section class={styles.screen}>
      <header class={styles.header}>
        <button
          type="button"
          class={styles.backBtn}
          aria-label="Back"
          data-focus-id="catalog-back"
          onClick={() => router.pop()}
        >
          <span class={styles.backGlyph}>
            <IconBack size={24} />
          </span>
        </button>
        <div class={styles.titleGroup}>
          <h1 class={styles.title}>{page()?.title ?? props.title}</h1>
          <Show when={page()?.subtitle ?? props.subtitle}>
            {(sub) => <p class={styles.subtitle}>{sub()}</p>}
          </Show>
        </div>
      </header>

      <div class={styles.body}>
        <Show when={error()}>
          {(msg) => (
            <div class={styles.errorBox} role="alert">
              <span>{msg()}</span>
              <button
                type="button"
                class={primitiveStyles.btnSecondary}
                onClick={() => void openCatalog()}
              >
                Retry
              </button>
            </div>
          )}
        </Show>

        <Show
          when={!loading()}
          fallback={
            <div class={`${styles.grid} ${props.landscape ? styles.gridLandscape : ""}`}>
              <For each={Array.from({ length: 12 })}>
                {() => (
                  <div class={styles.skeletonCard}>
                    <Skeleton height="100%" />
                  </div>
                )}
              </For>
            </div>
          }
        >
          <Show
            when={items().length > 0}
            fallback={
              <div class={styles.emptyState}>
                <h2 class="nuvio-title-md">No items in this catalog</h2>
                <p class={styles.emptyBody}>
                  Check back later or verify the addon source.
                </p>
              </div>
            }
          >
            <div
              ref={(el) => {
                setGridEl(el);
                queueMicrotask(measureGrid);
              }}
              class={styles.virtualList}
              data-focus-group="catalog-grid"
              style={{ height: `${rowVirtualizer.getTotalSize()}px` }}
            >
              <For each={rowVirtualizer.getVirtualItems()}>
                {(vRow) => {
                  const row = () => gridRows()[vRow.index];
                  return (
                    <Show when={row()}>
                      {(r) => (
                        <div
                          data-index={vRow.index}
                          ref={measureRow}
                          class={`${styles.virtualGridRow} ${props.landscape ? styles.gridLandscape : ""}`}
                          style={{
                            transform: `translateY(${vRow.start - scrollMargin()}px)`,
                            "grid-template-columns": `repeat(${gridCols()}, min(calc(${props.landscape ? 288 : 176} * var(--dp)), 100%))`,
                          }}
                        >
                          <For each={r().items}>
                            {(item, idx) => {
                              const key = stableMetaKey(item.type, item.id);
                              return (
                                <PosterCard
                                  item={item}
                                  variant="grid"
                                  aspect={props.landscape ? "landscape" : undefined}
                                  watched={watchedSet().has(key)}
                                  inLibrary={librarySet().has(key)}
                                  hoverPreviewEnabled
                                  focusId={`catalog-item-${r().startIdx + idx()}`}
                                  onOpenDetails={openDetails}
                                  onWatchedChange={(it, w) => {
                                    const k = stableMetaKey(it.type, it.id);
                                    setWatchedSet((prev) => {
                                      const n = new Set(prev);
                                      if (w) n.add(k);
                                      else n.delete(k);
                                      return n;
                                    });
                                  }}
                                  onLibraryChange={(it, lib) => {
                                    const k = stableMetaKey(it.type, it.id);
                                    setLibrarySet((prev) => {
                                      const n = new Set(prev);
                                      if (lib) n.add(k);
                                      else n.delete(k);
                                      return n;
                                    });
                                  }}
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

          <div ref={(el) => setSentinelEl(el)} class={styles.footer}>
            <Show when={loadingMore()}>
              <LoadingArc size={22} />
            </Show>
          </div>
        </Show>
      </div>
    </section>
  );
}
