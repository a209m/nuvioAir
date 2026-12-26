import {
  createEffect,
  createMemo,
  createSignal,
  For,
  onCleanup,
  Show,
} from "solid-js";
import { PosterCard } from "../components/PosterCard";
import { primitiveStyles, Skeleton } from "../components/Primitives";
import {
  discoveryIpc,
  normalizeDiscoveryError,
  posterMonogram,
  resolveDiscoveryImageUrl,
  type EntityBrowseDto,
  type EntityRailDto,
  type TmdbEntityMediaType,
} from "../core/discoveryIpc";
import { IconBack } from "../core/icons";
import { router } from "../core/router";
import styles from "./EntityBrowseScreen.module.css";

const TOP_RATED_MIN_VOTES = 200;

function filterTopRated(rail: EntityRailDto): EntityRailDto {
  if (rail.rail_type !== "top_rated") return rail;
  return {
    ...rail,
    items: rail.items.filter(
      (item) => item.vote_count == null || item.vote_count >= TOP_RATED_MIN_VOTES,
    ),
  };
}

export function EntityBrowseScreen(props: {
  entityKind: string;
  entityId: number;
  entityName: string;
  sourceType?: string;
}) {
  let reqSeq = 0;
  let alive = true;

  const [data, setData] = createSignal<EntityBrowseDto | null>(null);
  const [loading, setLoading] = createSignal(true);
  const [error, setError] = createSignal<string | null>(null);
  const [logoFailed, setLogoFailed] = createSignal(false);

  const initialMediaType = (): TmdbEntityMediaType =>
    props.entityKind === "network" ||
    props.sourceType === "tv" ||
    props.sourceType === "series"
      ? "tv"
      : "movie";

  const loadEntity = async (targetMediaType: TmdbEntityMediaType) => {
    const seq = ++reqSeq;
    setLoading(true);
    setError(null);
    setLogoFailed(false);
    try {
      const res = await discoveryIpc.entityBrowseLoad({
        kind: props.entityKind,
        id: props.entityId,
        name: props.entityName,
        source_type: props.sourceType ?? targetMediaType,
        media_type: targetMediaType,
      });
      if (!alive || seq !== reqSeq) return;
      setData({
        ...res,
        rails: res.rails.map(filterTopRated),
      });
      setLoading(false);
    } catch (err) {
      if (!alive || seq !== reqSeq) return;
      setError(normalizeDiscoveryError(err));
      setLoading(false);
    }
  };

  createEffect(() => {
    void props.entityKind;
    void props.entityId;
    void loadEntity(initialMediaType());
  });

  onCleanup(() => {
    alive = false;
  });

  const header = createMemo(() => data()?.header ?? null);
  const logoUrl = createMemo(() => resolveDiscoveryImageUrl(header()?.logo));
  const ambientBgUrl = createMemo(() => {
    const first = data()?.rails.find((r) => r.items.length > 0)?.items[0];
    return resolveDiscoveryImageUrl(first?.poster ?? first?.banner, 2048);
  });

  const kindLabel = createMemo(() =>
    (header()?.kind ?? props.entityKind).toUpperCase(),
  );

  const metaLine = createMemo(() =>
    [header()?.secondary_label, header()?.origin_country]
      .filter((part): part is string => Boolean(part && part.trim()))
      .join(" · "),
  );

  const visibleRails = createMemo(() =>
    (data()?.rails ?? []).filter((r) => r.items.length > 0),
  );

  const catalogueCount = createMemo(() =>
    visibleRails().reduce((sum, r) => sum + r.items.length, 0),
  );

  return (
    <div class={styles.screen}>
      <div class={styles.ambientLayer} aria-hidden="true">
        <Show when={ambientBgUrl()}>
          {(src) => <img src={src()} alt="" class={styles.ambientImg} />}
        </Show>
        <div class={styles.ambientScrim} />
      </div>

      <button
        type="button"
        class={styles.backBtn}
        aria-label="Back"
        onClick={() => router.pop()}
      >
        <span class={styles.backGlyph}>
          <IconBack size={24} />
        </span>
      </button>

      <div class={styles.layout}>
        <aside class={styles.sidebar}>
          <span class={styles.kindLabel}>{kindLabel()}</span>

          <Show
            when={logoUrl() && !logoFailed()}
            fallback={
              <div class={styles.fallbackHalo}>
                <div class={styles.fallbackBox}>
                  <span class={styles.fallbackInitials}>
                    {posterMonogram(header()?.name ?? props.entityName)}
                  </span>
                </div>
              </div>
            }
          >
            <div class={styles.logoBox}>
              <img
                src={logoUrl()!}
                alt={header()?.name ?? props.entityName}
                class={styles.logoImg}
                onError={() => setLogoFailed(true)}
              />
            </div>
          </Show>

          <div class={styles.identityHead}>
            <h1 class={styles.entityName}>{header()?.name ?? props.entityName}</h1>
            <Show when={metaLine()}>
              {(line) => <p class={styles.metaLine}>{line()}</p>}
            </Show>
          </div>

          <div class={styles.metaList}>
            <Show when={header()?.origin_country}>
              {(country) => (
                <div class={styles.metaItem}>
                  <span class={styles.metaKey}>COUNTRY</span>
                  <span class={styles.metaVal}>{country()}</span>
                </div>
              )}
            </Show>
            <Show when={header()?.secondary_label}>
              {(label) => (
                <div class={styles.metaItem}>
                  <span class={styles.metaKey}>TYPE</span>
                  <span class={styles.metaVal}>{label()}</span>
                </div>
              )}
            </Show>
            <Show when={catalogueCount() > 0 || header()?.item_count != null}>
              <div class={styles.metaItem}>
                <span class={styles.metaKey}>CATALOGUE</span>
                <span class={styles.metaVal}>
                  {(() => {
                    const count = catalogueCount() > 0 ? catalogueCount() : (header()?.item_count ?? 0);
                    return count === 1 ? "1 title" : `${count} titles`;
                  })()}
                </span>
              </div>
            </Show>
          </div>

          <Show when={header()?.description}>
            {(desc) => (
              <>
                <div class={styles.sidebarDivider} aria-hidden="true" />
                <div class={styles.aboutBlock}>
                  <span class={styles.metaKey}>ABOUT</span>
                  <p class={styles.description}>{desc()}</p>
                </div>
              </>
            )}
          </Show>
        </aside>

        <div class={styles.verticalDivider} aria-hidden="true" />

        <main class={styles.content}>
          <Show when={error()}>
            {(msg) => (
              <div class={styles.errorBox} role="alert">
                <span>{msg()}</span>
                <button
                  type="button"
                  class={primitiveStyles.btnSecondary}
                  onClick={() => void loadEntity(initialMediaType())}
                >
                  Retry
                </button>
              </div>
            )}
          </Show>

          <Show
            when={!loading()}
            fallback={
              <div class={styles.railSkeleton}>
                <Skeleton width="calc(140 * var(--dp))" height="calc(26 * var(--dp))" />
                <div class={styles.railTrack}>
                  <For each={Array.from({ length: 6 })}>
                    {() => (
                      <div class={styles.skeletonCard}>
                        <Skeleton height="100%" />
                      </div>
                    )}
                  </For>
                </div>
              </div>
            }
          >
            <Show
              when={visibleRails().length > 0}
              fallback={
                <div class={styles.emptyState}>No titles available.</div>
              }
            >
              <For each={visibleRails()}>
                {(rail) => (
                  <section class={styles.rail} aria-label={rail.title}>
                    <h2 class={styles.railTitle}>{rail.title}</h2>
                    <div
                      class={styles.railTrack}
                      data-focus-group={`entity-${rail.rail_type}`}
                    >
                      <For each={rail.items}>
                        {(item, idx) => (
                          <PosterCard
                            item={item}
                            variant="shelf"
                            hoverPreviewEnabled
                            focusId={`entity-${rail.rail_type}-${idx()}`}
                            onOpenDetails={(it) =>
                              router.push({
                                name: "Detail",
                                type: it.type,
                                id: it.id,
                                title: it.name,
                              })
                            }
                          />
                        )}
                      </For>
                    </div>
                  </section>
                )}
              </For>
            </Show>
          </Show>
        </main>
      </div>
    </div>
  );
}
