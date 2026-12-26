import { createEffect, createSignal, onCleanup, Show } from "solid-js";
import { LoadingArc, NuvioChip, NuvioScreen, primitiveStyles } from "../components/Primitives";
import { IconEye, IconPlay, IconVisibilityOff } from "../core/icons";
import { normalizeError } from "../core/ipc";
import {
  librarySourcesIpc,
  resolveArtworkUrl,
  type ShufflePickDto,
  type ShuffleSurfaceDto,
} from "../core/librarySourcesIpc";
import { router } from "../core/router";
import styles from "./ShuffleSheet.module.css";

const IconShuffle = () => (
  <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
    <path d="M16 3h5v5M4 20 21 3M21 16v5h-5M15 15l6 6M4 4l5 5" />
  </svg>
);

export interface ShuffleSheetProps {
  contentId?: string;
  title?: string;
  surface?: ShuffleSurfaceDto;
  asModal?: boolean;
  open?: boolean;
  onClose?: () => void;
  onPlayPick?: (pick: ShufflePickDto) => void;
  onToggleFullscreen?: () => void;
}

export function ShuffleSheet(props: ShuffleSheetProps) {
  const [includeWatched, setIncludeWatched] = createSignal(false);
  const [blurSpoilers, setBlurSpoilers] = createSignal(true);
  const [pick, setPick] = createSignal<ShufflePickDto | null>(null);
  const [loading, setLoading] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);

  let reqSeq = 0;
  let mounted = true;
  onCleanup(() => {
    mounted = false;
  });

  const roll = async (currentVideoId: string | null) => {
    const seq = ++reqSeq;
    setLoading(true);
    setError(null);
    try {
      const next = await librarySourcesIpc.shufflePick(
        props.contentId ?? "tt11280740",
        props.surface ?? "DETAIL",
        includeWatched(),
        currentVideoId,
      );
      if (!mounted || seq !== reqSeq) return;
      setPick(next);
    } catch (err) {
      if (!mounted || seq !== reqSeq) return;
      setError(normalizeError(err));
    } finally {
      if (mounted && seq === reqSeq) setLoading(false);
    }
  };

  createEffect(() => {
    if (props.asModal && !props.open) return;
    void includeWatched();
    void props.contentId;
    void roll(null);
  });

  createEffect(() => {
    if (!props.asModal || !props.open || !props.onClose) return;
    const unreg = router.registerBackHandler(() => {
      props.onClose?.();
      return true;
    });
    onCleanup(unreg);
  });

  const handlePlay = () => {
    const current = pick();
    if (!current) return;
    if (props.onPlayPick) {
      props.onPlayPick(current);
      return;
    }
    router.push({
      name: "Detail",
      type: "series",
      id: current.content_id,
      title: current.show_title,
      episodeFocus: {
        videoId: current.video_id,
        seasonNumber: current.season,
        episodeNumber: current.episode,
      },
    });
    props.onClose?.();
  };

  const body = () => {
    const current = pick();
    const shouldBlur = () => Boolean(current && blurSpoilers() && !current.watched);
    const thumb = () => resolveArtworkUrl(current?.thumbnail);
    return (
      <>
        <div class={styles.controlsRow}>
          <div class={styles.metaRow}>
            <NuvioChip
              focusId="shuffle-unwatched-only"
              active={!includeWatched()}
              onClick={() => setIncludeWatched(false)}
            >
              Unwatched only
            </NuvioChip>
            <NuvioChip
              focusId="shuffle-include-watched"
              active={includeWatched()}
              onClick={() => setIncludeWatched(true)}
            >
              Include watched
            </NuvioChip>
          </div>
          <NuvioChip
            focusId="shuffle-spoiler-blur"
            active={blurSpoilers()}
            onClick={() => setBlurSpoilers((v) => !v)}
          >
            <Show when={blurSpoilers()} fallback={<IconEye size={14} />}>
              <IconVisibilityOff size={14} />
            </Show>
            <span>Spoiler blur</span>
          </NuvioChip>
        </div>

        <Show when={error()}>
          {(msg) => <div class={styles.errorBox} role="alert">{msg()}</div>}
        </Show>

        <Show when={!loading() && current} fallback={<LoadingArc size={26} />}>
          {(ep) => (
            <div class={styles.pickCard}>
              <div class={styles.thumbWrap}>
                <Show
                  when={!shouldBlur() ? thumb() : null}
                  fallback={
                    <div class={styles.thumbPlaceholder}>
                      <Show when={shouldBlur()} fallback={<IconShuffle />}>
                        <IconVisibilityOff size={32} />
                        <span class="nuvio-body-sm">Thumbnail hidden (unwatched episode)</span>
                      </Show>
                    </div>
                  }
                >
                  {(src) => <img class={styles.thumbImg} src={src()} alt={ep().title ?? ep().show_title} />}
                </Show>
                <span class={styles.thumbWatchedOverlay}>
                  {ep().watched ? "Watched" : "Unwatched"}
                </span>
              </div>

              <div class={styles.metaRow}>
                <span class={styles.pickLabel}>Random pick</span>
              </div>
              <span class={styles.epCode}>
                S{String(ep().season).padStart(2, "0")} · E{String(ep().episode).padStart(2, "0")}
              </span>

              <div>
                <h2 class="type-headline-large">{ep().title ?? `${ep().show_title} Episode ${ep().episode}`}</h2>
                <span class="nuvio-body-sm" style={{ color: "var(--text-muted)" }}>
                  {ep().show_title}
                </span>
              </div>

              <Show when={ep().overview}>
                <p class={`${styles.overview} type-body-medium`}>
                  {shouldBlur() ? "Overview hidden while spoiler blur is enabled." : ep().overview}
                </p>
              </Show>

              <div class={styles.actionsStack}>
                <button
                  type="button"
                  class={primitiveStyles.btnPrimary}
                  data-focus-id="shuffle-play-btn"
                  style={{ width: "100%" }}
                  onClick={handlePlay}
                >
                  <IconPlay size={16} />
                  <span>Play / View Episode</span>
                </button>
                <div class={styles.actionsRow}>
                  <button
                    type="button"
                    class={primitiveStyles.btnSecondary}
                    data-focus-id="shuffle-roll-again"
                    style={{ flex: "1 1 160px" }}
                    disabled={ep().eligible_count <= 1}
                    onClick={() => void roll(ep().video_id)}
                  >
                    <IconShuffle />
                    <span>Roll Again</span>
                  </button>
                  <Show when={props.onClose}>
                    <button
                      type="button"
                      class={primitiveStyles.btnSecondary}
                      onClick={props.onClose}
                    >
                      Close
                    </button>
                  </Show>
                </div>
              </div>
            </div>
          )}
        </Show>
      </>
    );
  };

  return (
    <Show
      when={props.asModal}
      fallback={
        <NuvioScreen
          title={props.title ?? "Episode Shuffle"}
          subtitle="Non-repeating bag picker per show"
          onBack={() => router.pop()}
          onToggleFullscreen={props.onToggleFullscreen}
        >
          <div class={styles.inlineWrap} data-focus-group="shuffle_inline">
            {body()}
          </div>
        </NuvioScreen>
      }
    >
      <Show when={props.open}>
        <div
          class={styles.overlay}
          data-focus-zone="overlay"
          onClick={(e) => {
            if (e.target === e.currentTarget) props.onClose?.();
          }}
        >
          <div class={styles.sheet} role="dialog" aria-modal="true" aria-label="Episode Shuffle">
            <div class={styles.handle} aria-hidden="true" />
            <h2 class="type-title-large">{props.title ?? "Episode Shuffle"}</h2>
            {body()}
          </div>
        </div>
      </Show>
    </Show>
  );
}
