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
  calculateLiveAge,
  discoveryIpc,
  normalizeDiscoveryError,
  posterMonogram,
  resolveDiscoveryImageUrl,
  type MetaPreviewDto,
  type PersonDetailDto,
} from "../core/discoveryIpc";
import { IconBack, IconChevronRight } from "../core/icons";
import { router } from "../core/router";
import styles from "./PersonDetailScreen.module.css";

function ExpandableBio(props: { text: string }) {
  let textRef: HTMLParagraphElement | undefined;
  const [expanded, setExpanded] = createSignal(false);
  const [canExpand, setCanExpand] = createSignal(false);

  const measure = () => {
    if (!textRef || expanded()) return;
    setCanExpand(textRef.scrollHeight > textRef.clientHeight + 1);
  };

  createEffect(() => {
    void props.text;
    setExpanded(false);
    queueMicrotask(measure);
  });

  createEffect(() => {
    if (!textRef || typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(measure);
    ro.observe(textRef);
    onCleanup(() => ro.disconnect());
  });

  return (
    <div
      class={`${styles.bioExpandWrap} ${canExpand() ? styles.bioExpandInteractive : ""}`}
      onClick={() => {
        if (canExpand()) setExpanded((v) => !v);
      }}
    >
      <p
        ref={textRef}
        class={`${styles.bio} ${expanded() ? "" : styles.bioClamped}`}
      >
        {props.text}
      </p>
      <Show when={canExpand()}>
        <button
          type="button"
          class={styles.bioToggle}
          onClick={(e) => {
            e.stopPropagation();
            setExpanded((v) => !v);
          }}
        >
          <span>{expanded() ? "Show Less" : "Show More"}</span>
          <span
            class={`${styles.bioChevron} ${expanded() ? styles.bioChevronUp : ""}`}
            aria-hidden="true"
          >
            <IconChevronRight size={20} />
          </span>
        </button>
      </Show>
    </div>
  );
}

export function PersonDetailScreen(props: {
  personId: number;
  personName: string;
  personPhoto?: string;
  preferCrew?: boolean;
}) {
  let reqSeq = 0;
  let alive = true;

  const [data, setData] = createSignal<PersonDetailDto | null>(null);
  const [loading, setLoading] = createSignal(true);
  const [error, setError] = createSignal<string | null>(null);
  const [photoFailed, setPhotoFailed] = createSignal(false);

  const loadPerson = async () => {
    const seq = ++reqSeq;
    setLoading(true);
    setError(null);
    setPhotoFailed(false);
    try {
      const res = await discoveryIpc.personLoad(props.personId);
      if (!alive || seq !== reqSeq) return;
      setData(res);
      setLoading(false);
    } catch (err) {
      if (!alive || seq !== reqSeq) return;
      setError(normalizeDiscoveryError(err));
      setLoading(false);
    }
  };

  createEffect(() => {
    void props.personId;
    void loadPerson();
  });

  onCleanup(() => {
    alive = false;
  });

  const detail = createMemo(() => data()?.detail ?? null);
  const photoUrl = createMemo(() =>
    resolveDiscoveryImageUrl(detail()?.profile_photo ?? props.personPhoto),
  );
  const age = createMemo(() => {
    const d = detail();
    if (!d) return null;
    return calculateLiveAge(d.birthday, d.deathday) ?? data()?.age ?? null;
  });

  const birthLine = createMemo(() => {
    const d = detail();
    if (!d?.birthday) return null;
    const currentAge = age();
    if (d.deathday) {
      return currentAge != null
        ? `${d.birthday} – ${d.deathday} (age ${currentAge})`
        : `${d.birthday} – ${d.deathday}`;
    }
    return currentAge != null ? `${d.birthday} (age ${currentAge})` : d.birthday;
  });

  const rails = createMemo<Array<{ id: string; title: string; items: MetaPreviewDto[] }>>(() => {
    const d = data();
    if (!d) return [];
    const list: Array<{ id: string; title: string; items: MetaPreviewDto[] }> = [
      { id: "popular", title: "Popular", items: d.popular_credits ?? [] },
      { id: "latest", title: "Latest", items: d.latest_credits ?? [] },
      { id: "upcoming", title: "Upcoming", items: d.upcoming_credits ?? [] },
    ];
    return list.filter((r) => r.items.length > 0);
  });

  return (
    <div class={styles.screen}>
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
          <div class={styles.avatarHalo}>
            <div class={styles.avatarFrame}>
              <Show
                when={photoUrl() && !photoFailed()}
                fallback={
                  <span class={styles.avatarInitials}>
                    {posterMonogram(detail()?.name ?? props.personName)}
                  </span>
                }
              >
                <img
                  src={photoUrl()!}
                  alt={detail()?.name ?? props.personName}
                  class={styles.avatarImg}
                  onError={() => setPhotoFailed(true)}
                />
              </Show>
            </div>
          </div>

          <h1 class={styles.personName}>{detail()?.name ?? props.personName}</h1>

          <div class={styles.metaList}>
            <Show when={birthLine()}>
              {(line) => (
                <div class={styles.metaItem}>
                  <span class={styles.metaKey}>BORN</span>
                  <span class={styles.metaVal}>
                    <bdi dir="ltr">{line()}</bdi>
                  </span>
                </div>
              )}
            </Show>
            <Show when={detail()?.place_of_birth}>
              {(place) => (
                <div class={styles.metaItem}>
                  <span class={styles.metaKey}>PLACE OF BIRTH</span>
                  <span class={styles.metaVal}>{place()}</span>
                </div>
              )}
            </Show>
            <Show when={data()?.credit_summary}>
              {(summary) => (
                <div class={styles.metaItem}>
                  <span class={styles.metaKey}>CREDITS</span>
                  <span class={styles.metaVal}>{summary()}</span>
                </div>
              )}
            </Show>
          </div>

          <Show when={detail()?.biography}>
            {(bio) => (
              <>
                <div class={styles.sidebarDivider} aria-hidden="true" />
                <div class={styles.bioBlock}>
                  <span class={styles.metaKey}>BIOGRAPHY</span>
                  <ExpandableBio text={bio()} />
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
                  onClick={() => void loadPerson()}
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
              when={rails().length > 0}
              fallback={
                <div class={styles.emptyCredits}>No credits available.</div>
              }
            >
              <For each={rails()}>
                {(rail) => (
                  <section class={styles.rail} aria-label={rail.title}>
                    <h2 class={styles.railTitle}>{rail.title}</h2>
                    <div
                      class={styles.railTrack}
                      data-focus-group={`person-${rail.id}`}
                    >
                      <For each={rail.items}>
                        {(item, idx) => (
                          <PosterCard
                            item={item}
                            variant="shelf"
                            hoverPreviewEnabled
                            focusId={`person-${rail.id}-${idx()}`}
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
