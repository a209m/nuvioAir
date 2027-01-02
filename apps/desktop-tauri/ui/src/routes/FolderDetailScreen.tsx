import { createWindowVirtualizer } from "@tanstack/solid-virtual";
import { createEffect, createMemo, createSignal, For, onCleanup, onMount, Show } from "solid-js";
import { LoadingArc, NuvioChip, NuvioScreen, primitiveStyles } from "../components/Primitives";
import { isPreblurredImageUrl } from "../core/discoveryIpc";
import { normalizeError } from "../core/ipc";
import {
  librarySourcesIpc,
  resolveArtworkUrl,
  type FolderDetailDto,
  type MetaPreviewDto,
} from "../core/librarySourcesIpc";
import { router } from "../core/router";
import styles from "./FolderDetailScreen.module.css";

function readUiScale(): number {
  if (typeof document === "undefined" || typeof window === "undefined") return 1;
  const parsed = Number.parseFloat(
    window.getComputedStyle(document.documentElement).getPropertyValue("--ui-scale"),
  );
  return Number.isFinite(parsed) && parsed > 0 ? parsed : 1;
}

export interface FolderDetailScreenProps {
  collectionId: string;
  folderId: string;
  title: string;
  onToggleFullscreen?: () => void;
}

export function FolderDetailScreen(props: FolderDetailScreenProps) {
  const [data, setData] = createSignal<FolderDetailDto | null>(null);
  const [items, setItems] = createSignal<MetaPreviewDto[]>([]);
  const [sourceIndex, setSourceIndex] = createSignal(0);
  const [loading, setLoading] = createSignal(true);
  const [loadingMore, setLoadingMore] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [uiScale, setUiScale] = createSignal(readUiScale());
  const [isDesktop, setIsDesktop] = createSignal(true);
  const [gridCols, setGridCols] = createSignal(5);
  const [scrollMargin, setScrollMargin] = createSignal(0);

  const [gridEl, setGridEl] = createSignal<HTMLDivElement | null>(null);
  let reqSeq = 0;
  let mounted = true;

  const isLandscapeGrid = createMemo(
    () => items().length > 0 && items().every((i) => i.poster_shape === "LANDSCAPE"),
  );

  const measureGrid = () => {
    const scale = readUiScale();
    setUiScale(scale);
    const desktop =
      typeof document !== "undefined" && document.documentElement.dataset.bp768 === "1";
    setIsDesktop(desktop);
    const landscape = isLandscapeGrid();
    const cardDp = landscape ? (desktop ? 248 : 220) : desktop ? 168 : 132;
    const gapDp = desktop ? 12 : 10;
    const el = gridEl();
    if (!el || !el.isConnected || !el.ownerDocument.defaultView) {
      const w = typeof window !== "undefined" ? Math.max(320, window.innerWidth - 64) : 1024;
      setGridCols(Math.max(1, Math.floor((w + gapDp * scale) / ((cardDp + gapDp) * scale))));
      return;
    }
    const rect = el.getBoundingClientRect();
    if (rect.width > 0) {
      setGridCols(Math.max(1, Math.floor((rect.width + gapDp * scale) / ((cardDp + gapDp) * scale))));
    }
    if (rect.width > 0 || rect.height > 0) {
      const next = Math.max(0, Math.round(rect.top + window.scrollY));
      setScrollMargin((prev) => (Math.abs(prev - next) > 1 ? next : prev));
    }
  };

  const gridRows = createMemo(() => {
    const list = items();
    const cols = gridCols();
    const rows: MetaPreviewDto[][] = [];
    for (let i = 0; i < list.length; i += cols) {
      rows.push(list.slice(i, i + cols));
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
      const first = gridRows()[index]?.[0];
      return first
        ? `${gridCols()}:${isLandscapeGrid() ? "l" : "p"}:${first.type}:${first.id}`
        : `folder-empty-${index}`;
    },
    estimateSize: () => Math.round((isLandscapeGrid() ? 200 : 320) * uiScale()),
    overscan: 3,
  });

  createEffect(() => {
    void uiScale();
    void gridCols();
    void isLandscapeGrid();
    void isDesktop();
    void gridRows().length;
    const first = gridRows()[0]?.[0];
    void (first ? `${first.type}:${first.id}` : "");
    queueMicrotask(() => {
      if (mounted && !loading() && gridRows().length > 0) {
        rowVirtualizer.measure();
      }
    });
  });

  const measureRow = (el: HTMLDivElement) => {
    if (el.isConnected) rowVirtualizer.measureElement(el);
    else queueMicrotask(() => { if (mounted && el.isConnected) rowVirtualizer.measureElement(el); });
  };

  createEffect(() => {
    const el = gridEl();
    if (!el || typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(measureGrid);
    ro.observe(el);
    onCleanup(() => ro.disconnect());
  });

  onMount(() => {
    measureGrid();
    window.addEventListener("resize", measureGrid, { passive: true });
    onCleanup(() => {
      mounted = false;
      window.removeEventListener("resize", measureGrid);
    });
  });

  const fetchPage = async (tabIdx: number, skip: number, append: boolean) => {
    const seq = ++reqSeq;
    if (append) setLoadingMore(true);
    else setLoading(true);
    setError(null);
    try {
      const res = await librarySourcesIpc.collectionsFolderLoad(
        props.collectionId,
        props.folderId,
        tabIdx,
        skip,
      );
      if (!mounted || seq !== reqSeq) return;
      setData(res);
      setItems((prev) => {
        if (!append) return res.items;
        const seen = new Set(prev.map((p) => `${p.type}:${p.id}`));
        return [...prev, ...res.items.filter((p) => !seen.has(`${p.type}:${p.id}`))];
      });
    } catch (err) {
      if (!mounted || seq !== reqSeq) return;
      setError(normalizeError(err));
    } finally {
      if (mounted && seq === reqSeq) {
        setLoading(false);
        setLoadingMore(false);
      }
    }
  };

  createEffect(() => {
    void props.collectionId;
    void props.folderId;
    setSourceIndex(0);
    void fetchPage(0, 0, false);
  });

  createEffect(() => {
    void loading();
    void items().length;
    void isLandscapeGrid();
    void data()?.tabs.length;
    void data()?.cover_image_url;
    queueMicrotask(measureGrid);
  });

  const handleSelectTab = (idx: number) => {
    if (idx === sourceIndex()) return;
    setSourceIndex(idx);
    void fetchPage(idx, 0, false);
  };

  const blurredBackdropUrl = () => resolveArtworkUrl(data()?.cover_image_url, 160, true);
  const heroBannerUrl = () => resolveArtworkUrl(data()?.cover_image_url, 1280);

  return (
    <div class={styles.shell}>
      <div class={styles.backdropLayer} aria-hidden="true">
        <Show when={blurredBackdropUrl()}>
          {(src) => (
            <img
              class={styles.backdropImg}
              src={src()}
              data-preblurred={isPreblurredImageUrl(src()) ? "true" : undefined}
              alt=""
              loading="lazy"
              decoding="async"
            />
          )}
        </Show>
        <div class={styles.backdropScrim} />
      </div>

      <NuvioScreen
        title={data()?.title ?? props.title}
        subtitle={`${items().length} titles`}
        onBack={() => router.pop()}
        onToggleFullscreen={props.onToggleFullscreen}
      >
        <Show when={error()}>
          {(msg) => <div class={styles.errorBox} role="alert">{msg()}</div>}
        </Show>

        <Show when={heroBannerUrl()}>
          {(src) => (
            <div class={`${styles.heroBanner} nuvio-card-depth`}>
              <img class={styles.heroBannerImg} src={src()} alt="" loading="lazy" decoding="async" />
              <div class={styles.heroBannerScrim} aria-hidden="true" />
            </div>
          )}
        </Show>

        <Show when={(data()?.tabs.length ?? 0) > 1}>
          <div class={styles.tabs} role="tablist" aria-label="Folder sources" data-focus-group="folder_tabs">
            <For each={data()?.tabs ?? []}>
              {(tab, idx) => (
                <NuvioChip
                  focusId={`folder-tab-${idx()}`}
                  active={sourceIndex() === idx()}
                  onClick={() => handleSelectTab(idx())}
                >
                  {tab.label}
                </NuvioChip>
              )}
            </For>
          </div>
        </Show>

        <Show when={!loading()} fallback={<LoadingArc size={28} />}>
          <Show
            when={items().length > 0}
            fallback={
              <div class={`${styles.emptyState} nuvio-surface-edge`}>
                <span class="type-title-large">No titles in this folder</span>
                <span class="nuvio-body-sm">Add or switch a source tab to populate this collection folder.</span>
              </div>
            }
          >
            <div
              ref={(el) => {
                setGridEl(el);
                queueMicrotask(measureGrid);
              }}
              class={styles.virtualList}
              data-focus-group="folder_grid"
              style={{ height: `${rowVirtualizer.getTotalSize()}px` }}
            >
              <For each={rowVirtualizer.getVirtualItems()}>
                {(vRow) => {
                  const rowItems = () => gridRows()[vRow.index] ?? [];
                  const colTemplate = () => {
                    const cardDp = isLandscapeGrid()
                      ? isDesktop()
                        ? 248
                        : 220
                      : isDesktop()
                        ? 168
                        : 132;
                    return isDesktop()
                      ? `repeat(${gridCols()}, calc(${cardDp} * var(--dp)))`
                      : `repeat(${gridCols()}, minmax(0, 1fr))`;
                  };
                  return (
                    <div
                      data-index={vRow.index}
                      ref={measureRow}
                      class={styles.virtualGridRow}
                      style={{
                        transform: `translateY(${vRow.start - scrollMargin()}px)`,
                        "grid-template-columns": colTemplate(),
                      }}
                    >
                      <For each={rowItems()}>
                        {(item) => {
                          const art = resolveArtworkUrl(item.poster ?? item.banner);
                          const shapeClass = () =>
                            item.poster_shape === "LANDSCAPE"
                              ? styles.posterLandscape
                              : item.poster_shape === "SQUARE"
                                ? styles.posterSquare
                                : "";
                          return (
                            <button
                              type="button"
                              class={styles.tile}
                              data-focus-id={`folder-item-${item.type}-${item.id}`}
                              onClick={() =>
                                router.push({
                                  name: "Detail",
                                  type: item.type,
                                  id: item.id,
                                  title: item.name,
                                })
                              }
                            >
                              <div class={`${styles.posterBox} nuvio-card-depth ${shapeClass()}`}>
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
                                  {(src) => (
                                    <img
                                      class={styles.posterImg}
                                      src={src()}
                                      alt={item.name}
                                      loading="lazy"
                                      decoding="async"
                                    />
                                  )}
                                </Show>
                                <Show when={item.imdb_rating}>
                                  <span class={styles.ratingPill}>IMDb {item.imdb_rating}</span>
                                </Show>
                              </div>
                              <span class={styles.title}>{item.name}</span>
                              <span class={styles.sub}>
                                {item.release_info ?? item.type}
                              </span>
                            </button>
                          );
                        }}
                      </For>
                    </div>
                  );
                }}
              </For>
            </div>
          </Show>

          <Show when={data()?.has_more && data()?.next_skip != null}>
            <div class={styles.loadMoreWrap}>
              <button
                type="button"
                class={primitiveStyles.btnSecondary}
                data-focus-id="folder-load-more"
                disabled={loadingMore()}
                onClick={() => void fetchPage(sourceIndex(), data()!.next_skip!, true)}
              >
                <Show when={loadingMore()} fallback={<span>Load more</span>}>
                  <LoadingArc size={16} />
                  <span>Loading…</span>
                </Show>
              </button>
            </div>
          </Show>
        </Show>
      </NuvioScreen>
    </div>
  );
}
