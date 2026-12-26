import { createVirtualizer } from "@tanstack/solid-virtual";
import { createMemo, createSignal, For, onCleanup, Show } from "solid-js";
import { IconCheck } from "../../core/icons";
import {
  formatPlayerTime,
  type MpvChapter,
  type PlayerAction,
  type PlayerEpisodeItem,
  type PlayerSourceItem,
} from "../../core/playerIpc";
import { IconPlay } from "./PlayerIcons";
import styles from "./PlayerModals.module.css";

export type SideDrawerMode = "sources" | "episodes" | "chapters";

export interface SourceFilterChip {
  id: string;
  label: string;
}

export interface ExtendedSourceItem extends PlayerSourceItem {
  filterId?: string;
}

export interface ExtendedEpisodeItem extends PlayerEpisodeItem {
  code?: string;
}

interface SourcesEpisodesModalProps {
  mode: SideDrawerMode;
  contextLabel?: string;
  sources: readonly ExtendedSourceItem[];
  sourceFilters?: readonly SourceFilterChip[];
  episodes: readonly ExtendedEpisodeItem[];
  chapters: readonly MpvChapter[];
  positionSecs: number;
  durationSecs: number;
  blurUnwatched?: boolean;
  onSelectSource?: (source: PlayerSourceItem) => void;
  onSelectEpisode?: (episode: PlayerEpisodeItem) => void;
  onSeekChapter: (chapter: MpvChapter, index: number) => void;
  onDispatch: (action: PlayerAction) => void;
  onClose: () => void;
}

export function SourcesEpisodesModal(props: SourcesEpisodesModalProps) {
  const [sourceFilter, setSourceFilter] = createSignal("all");
  const [seasonFilter, setSeasonFilter] = createSignal<number | null>(null);
  const [sourceScrollEl, setSourceScrollEl] = createSignal<HTMLDivElement | null>(null);
  let mounted = true;
  onCleanup(() => {
    mounted = false;
  });
  const attachSourceScrollRef = (el: HTMLDivElement | undefined) => {
    if (!el) {
      setSourceScrollEl(null);
      return;
    }
    if (el.isConnected && el.ownerDocument.defaultView) {
      setSourceScrollEl(el);
    } else {
      queueMicrotask(() => {
        if (mounted && el.isConnected && el.ownerDocument.defaultView) {
          setSourceScrollEl(el);
        }
      });
    }
  };

  const addonFilters = createMemo<SourceFilterChip[]>(() => {
    if (props.sourceFilters && props.sourceFilters.length > 0) {
      return [...props.sourceFilters];
    }
    const set = new Set<string>();
    for (const s of props.sources) {
      if (s.addonName) set.add(s.addonName);
    }
    if (set.size <= 1) return [];
    return [{ id: "all", label: "All" }, ...Array.from(set).map((name) => ({ id: name, label: name }))];
  });

  const filteredSources = createMemo(() => {
    const f = sourceFilter();
    if (!f || f === "all") return props.sources;
    if (props.sourceFilters && props.sourceFilters.length > 0) {
      return props.sources.filter((s) => s.filterId === f);
    }
    return props.sources.filter((s) => s.addonName === f);
  });

  const seasons = createMemo(() => {
    const set = new Set<number>();
    for (const ep of props.episodes) set.add(ep.season);
    return Array.from(set).sort((a, b) => a - b);
  });

  const activeSeason = createMemo<number | null>(() => {
    const explicit = seasonFilter();
    const list = seasons();
    if (explicit !== null && list.includes(explicit)) return explicit;
    const current = props.episodes.find((ep) => ep.isCurrent);
    if (current) return current.season;
    return list[0] ?? null;
  });

  const filteredEpisodes = createMemo(() => {
    const f = activeSeason();
    if (f === null) return props.episodes;
    return props.episodes.filter((ep) => ep.season === f);
  });

  const currentChapterIdx = createMemo(() => {
    const posMs = props.positionSecs * 1000;
    let active = -1;
    for (let i = 0; i < props.chapters.length; i++) {
      if (props.chapters[i].start_ms <= posMs) active = i;
    }
    return active;
  });

  const virtualizer = createVirtualizer({
    get count() {
      return filteredSources().length;
    },
    getScrollElement: () => sourceScrollEl(),
    estimateSize: () => 121,
    overscan: 6,
  });

  const drawerTitle = () => {
    if (props.mode === "sources") return "Sources";
    if (props.mode === "episodes") return "Episodes";
    return "Chapters";
  };

  return (
    <div
      class={styles.sideBackdrop}
      role="dialog"
      aria-modal="true"
      aria-label={drawerTitle()}
      onClick={(e) => {
        if (e.target === e.currentTarget) props.onClose();
      }}
    >
      <div class={styles.sidePanel}>
        <div class={styles.panelHeader}>
          <h2 class={styles.panelTitle}>{drawerTitle()}</h2>
          <div class={styles.headerActions}>
            <Show when={props.mode === "sources"}>
              <button
                type="button"
                class={styles.btn}
                onClick={() => props.onDispatch({ type: "reloadSources" })}
              >
                Reload
              </button>
            </Show>
            <button type="button" class={styles.btn} onClick={props.onClose}>
              Close
            </button>
          </div>
        </div>

        {/* Sources View (virtualized via @tanstack/solid-virtual) */}
        <Show when={props.mode === "sources"}>
          <Show when={props.contextLabel}>
            <div class={styles.panelContext}>{props.contextLabel}</div>
          </Show>
          <Show when={addonFilters().length > 0}>
            <div class={`${styles.chipRow} ${styles.sourceChipRow}`}>
              <For each={addonFilters()}>
                {(f) => (
                  <button
                    type="button"
                    class={`${styles.chip} ${styles.sourceChip} ${sourceFilter() === f.id ? styles.chipSelected : ""}`}
                    onClick={() => setSourceFilter(f.id)}
                  >
                    {f.label}
                  </button>
                )}
              </For>
            </div>
          </Show>
          <Show
            when={filteredSources().length > 0}
            fallback={<div class={styles.emptyText}>No alternate sources available for this playback session.</div>}
          >
            <div ref={attachSourceScrollRef} class={`${styles.virtualViewport} ${styles.sourceViewport}`}>
              <div style={{ height: `${virtualizer.getTotalSize()}px`, position: "relative" }}>
                <For each={virtualizer.getVirtualItems()}>
                  {(vItem) => {
                    const source = () => filteredSources()[vItem.index];
                    return (
                      <Show when={source()}>
                        {(s) => (
                          <div
                            ref={(el) => {
                              if (el) {
                                queueMicrotask(() => {
                                  if (mounted && el.isConnected) virtualizer.measureElement(el);
                                });
                              }
                            }}
                            data-index={vItem.index}
                            class={styles.virtualItem}
                            style={{ transform: `translateY(${vItem.start}px)` }}
                          >
                            <button
                              type="button"
                              class={`${styles.listRow} ${styles.sourceRow} ${s().isCurrent ? styles.listRowActive : ""}`}
                              onClick={() => {
                                props.onDispatch({ type: "selectSource", index: s().index });
                                props.onSelectSource?.(s());
                                props.onClose();
                              }}
                            >
                              <div class={styles.listRowText}>
                                <span class={styles.sourceTopRow}>
                                  <span class={styles.listRowPrimary}>{s().title}</span>
                                  <Show when={s().isCurrent}>
                                    <span class={styles.statusChip}>Playing</span>
                                  </Show>
                                </span>
                                <Show when={s().subtitle || s().addonName}>
                                  <span class={styles.listRowMeta}>
                                    {[s().addonName, s().subtitle].filter(Boolean).join(" · ")}
                                  </span>
                                </Show>
                                <Show when={(s().badges && s().badges!.length > 0) || s().sizeLabel}>
                                  <span class={styles.streamBadgeRow}>
                                    <For each={s().badges ?? []}>
                                      {(b) => <span class={styles.badge}>{b}</span>}
                                    </For>
                                    <Show when={s().sizeLabel}>
                                      <span class={styles.streamSizeBadge}>{s().sizeLabel}</span>
                                    </Show>
                                  </span>
                                </Show>
                              </div>
                            </button>
                          </div>
                        )}
                      </Show>
                    );
                  }}
                </For>
              </div>
            </div>
          </Show>
        </Show>

        {/* Episodes View */}
        <Show when={props.mode === "episodes"}>
          <Show when={seasons().length > 1}>
            <div class={`${styles.chipRow} ${styles.seasonChipRow}`}>
              <For each={seasons()}>
                {(s) => (
                  <button
                    type="button"
                    class={`${styles.chip} ${styles.seasonChip} ${activeSeason() === s ? styles.chipSelected : ""}`}
                    onClick={() => setSeasonFilter(s)}
                  >
                    Season {s}
                  </button>
                )}
              </For>
            </div>
          </Show>
          <div class={styles.scrollList}>
            <For each={filteredEpisodes()}>
              {(ep) => (
                <button
                  type="button"
                  class={`${styles.episodeCard} ${ep.isCurrent ? styles.episodeCardActive : ""}`}
                  onClick={() => {
                    props.onDispatch({ type: "selectEpisode", index: ep.index });
                    props.onSelectEpisode?.(ep);
                    props.onClose();
                  }}
                >
                  <div class={styles.episodeThumb}>
                    <Show when={ep.thumbnail}>
                      <img
                        src={ep.thumbnail}
                        alt=""
                        class={props.blurUnwatched && !ep.isWatched && !ep.isCurrent ? styles.episodeThumbBlur : ""}
                      />
                    </Show>
                    <span class={styles.episodeCodeOverlay}>
                      {ep.code || `S${ep.season} E${ep.episode}`}
                    </span>
                    <Show when={ep.isWatched}>
                      <span class={styles.episodeWatchedOverlay} aria-label="Watched">
                        <IconCheck size={14} />
                      </span>
                    </Show>
                  </div>
                  <div class={styles.listRowText}>
                    <span class={styles.listRowPrimary}>{ep.title}</span>
                    <Show when={ep.released}>
                      <span class={styles.listRowMeta}>{ep.released}</span>
                    </Show>
                    <Show when={ep.overview}>
                      <span class={styles.episodeOverview}>{ep.overview}</span>
                    </Show>
                  </div>
                </button>
              )}
            </For>
            <Show when={filteredEpisodes().length === 0}>
              <div class={styles.emptyText}>No episodes loaded.</div>
            </Show>
          </div>
        </Show>

        {/* Chapters View */}
        <Show when={props.mode === "chapters"}>
          <div class={`${styles.scrollList} ${styles.chaptersList}`}>
            <For each={props.chapters}>
              {(ch, idx) => {
                const isCurrent = () => currentChapterIdx() === idx();
                const startSec = () => ch.start_ms / 1000;
                const endSec = () =>
                  props.chapters[idx() + 1]
                    ? props.chapters[idx() + 1].start_ms / 1000
                    : props.durationSecs;
                const pct = () => {
                  const span = endSec() - startSec();
                  if (!isCurrent() || span <= 0) return 0;
                  return Math.min(100, Math.max(0, ((props.positionSecs - startSec()) / span) * 100));
                };
                return (
                  <button
                    type="button"
                    class={`${styles.chapterRow} ${isCurrent() ? styles.chapterRowCurrent : ""}`}
                    onClick={() => {
                      props.onSeekChapter(ch, idx());
                      props.onClose();
                    }}
                  >
                    <div class={styles.chapterRowMain}>
                      <span class={styles.chapterRowLead}>
                        <Show when={isCurrent()} fallback={idx() + 1}>
                          <IconPlay size={20} />
                        </Show>
                      </span>
                      <span class={styles.chapterRowName}>{ch.title || `Chapter ${idx() + 1}`}</span>
                      <span class={styles.monoValue}>{formatPlayerTime(startSec())}</span>
                    </div>
                    <Show when={isCurrent() && endSec() > startSec()}>
                      <div class={styles.chapterRowExtra}>
                        <div class={styles.chapterProgress}>
                          <span style={{ width: `${pct()}%` }} />
                        </div>
                        <span class={styles.listRowMeta}>
                          {formatPlayerTime(Math.max(0, endSec() - props.positionSecs))} left
                        </span>
                      </div>
                    </Show>
                  </button>
                );
              }}
            </For>
            <Show when={props.chapters.length === 0}>
              <div class={styles.emptyText}>No chapters in this media container.</div>
            </Show>
          </div>
        </Show>
      </div>
    </div>
  );
}
