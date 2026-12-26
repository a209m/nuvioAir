import {
  createEffect,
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
import { router } from "../core/router";
import styles from "./CatalogScreen.module.css";

export function CatalogScreen(props: {
  launchId: number;
  title: string;
  subtitle?: string;
  target?: CatalogTargetDto;
  landscape?: boolean;
}) {
  let reqSeq = 0;
  let alive = true;
  let loadMoreInFlight = false;
  let scrollSaveTimer = 0;
  let sentinelEl: HTMLDivElement | undefined;

  const [page, setPage] = createSignal<CatalogPageDto | null>(null);
  const [items, setItems] = createSignal<MetaPreviewDto[]>([]);
  const [loading, setLoading] = createSignal(true);
  const [loadingMore, setLoadingMore] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [watchedSet, setWatchedSet] = createSignal<Set<string>>(new Set());
  const [librarySet, setLibrarySet] = createSignal<Set<string>>(new Set());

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

  createEffect(() => {
    void props.launchId;
    void openCatalog();
  });

  onMount(() => {
    const computeCols = () => {
      const cell = props.landscape ? 300 : 188;
      return Math.max(2, Math.floor((window.innerWidth - 56) / cell));
    };

    const onScroll = () => {
      if (scrollSaveTimer) window.clearTimeout(scrollSaveTimer);
      scrollSaveTimer = window.setTimeout(() => {
        void discoveryIpc.catalogSaveScroll(props.launchId, Math.round(window.scrollY));
      }, 180);

      const total = items().length;
      const cur = page();
      if (!cur || cur.exhausted || cur.next_skip == null || total === 0) return;
      const thresholdItems = Math.max(18, computeCols() * 3);
      const docHeight = document.documentElement.scrollHeight;
      const viewBottom = window.scrollY + window.innerHeight;
      const estItemHeight = props.landscape ? 185 : 300;
      const rowsRemaining = Math.max(0, (docHeight - viewBottom) / estItemHeight);
      if (rowsRemaining * computeCols() <= thresholdItems) {
        void triggerLoadMore();
      }
    };

    const observer =
      typeof IntersectionObserver !== "undefined" && sentinelEl
        ? new IntersectionObserver(
            (entries) => {
              if (entries.some((e) => e.isIntersecting)) {
                void triggerLoadMore();
              }
            },
            { rootMargin: "600px" },
          )
        : null;
    if (observer && sentinelEl) observer.observe(sentinelEl);

    window.addEventListener("scroll", onScroll, { passive: true });
    onCleanup(() => {
      alive = false;
      if (scrollSaveTimer) window.clearTimeout(scrollSaveTimer);
      void discoveryIpc.catalogSaveScroll(props.launchId, Math.round(window.scrollY));
      observer?.disconnect();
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
              class={`${styles.grid} ${props.landscape ? styles.gridLandscape : ""}`}
              data-focus-group="catalog-grid"
            >
              <For each={items()}>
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
                      focusId={`catalog-item-${idx()}`}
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
          </Show>

          <div ref={sentinelEl} class={styles.footer}>
            <Show when={loadingMore()}>
              <LoadingArc size={22} />
            </Show>
          </div>
        </Show>
      </div>
    </section>
  );
}
