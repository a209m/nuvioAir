import { createEffect, createSignal, For, onCleanup, Show } from "solid-js";
import {
  describePlayerError,
  formatMmSs,
  formatSkipLabel,
  parseMmSs,
  playerIpc,
  type ParentalWarning,
  type PlayerAction,
  type PlayerNextEpisodeInfo,
  type SkipInterval,
} from "../../core/playerIpc";
import { IconClose, IconPlay, IconSkipNext } from "./PlayerIcons";
import styles from "./PlayerModals.module.css";

/* --------------------------------------------------------------------------
 * Floating Skip Intro / Recap / Credits Pill (15s auto-hide + chrome sync)
 * -------------------------------------------------------------------------- */
export function SkipPromptOverlay(props: {
  interval: SkipInterval;
  progressPct: number;
  showProgress: boolean;
  onSkip: () => void;
}) {
  return (
    <button
      type="button"
      class={styles.skipPrompt}
      aria-label={formatSkipLabel(props.interval.type)}
      onClick={(e) => {
        e.stopPropagation();
        props.onSkip();
      }}
    >
      <span class={styles.skipPromptRow}>
        <IconSkipNext size={20} />
        <span class={styles.skipPromptLabel}>{formatSkipLabel(props.interval.type)}</span>
      </span>
      <Show when={props.showProgress}>
        <span class={styles.skipProgressTrack}>
          <span
            class={styles.skipProgressFill}
            style={{ width: `${Math.min(100, Math.max(0, props.progressPct))}%` }}
          />
        </span>
      </Show>
    </button>
  );
}

/* --------------------------------------------------------------------------
 * Up Next Episode Card (swipe right > 8px or Esc to dismiss)
 * -------------------------------------------------------------------------- */
export function NextEpisodeCard(props: {
  info: PlayerNextEpisodeInfo;
  stillWatching?: boolean;
  countdownSecs?: number;
  statusText?: string;
  exitLabel?: string;
  hideProgress?: boolean;
  onPlayNow: () => void;
  onDismiss: () => void;
  onExit?: () => void;
}) {
  let dragStartX: number | null = null;
  const [dragOffset, setDragOffset] = createSignal(0);

  const countdownPct = () => {
    const c = props.countdownSecs;
    if (c === undefined || c < 0) return 0;
    return Math.min(100, Math.max(0, ((15 - Math.min(15, c)) / 15) * 100));
  };

  const resolvedExitLabel = () =>
    props.exitLabel ?? (props.stillWatching && props.onExit ? "Exit" : "");

  return (
    <div
      class={styles.nextEpisodeCard}
      style={{ transform: dragOffset() > 0 ? `translateX(${dragOffset()}px)` : undefined }}
      role="status"
      onClick={(e) => e.stopPropagation()}
      onPointerDown={(e) => {
        dragStartX = e.clientX;
      }}
      onPointerMove={(e) => {
        if (dragStartX === null) return;
        const dx = Math.max(0, e.clientX - dragStartX);
        setDragOffset(dx);
      }}
      onPointerUp={(e) => {
        if (dragStartX !== null && e.clientX - dragStartX > 8) {
          props.onDismiss();
        }
        dragStartX = null;
        setDragOffset(0);
      }}
      onPointerCancel={() => {
        dragStartX = null;
        setDragOffset(0);
      }}
    >
      <div class={styles.nextBody}>
        <div class={styles.nextThumb}>
          <Show when={props.info.thumbnail}>
            <img
              src={props.info.thumbnail}
              alt=""
              class={props.info.thumbnailBlurred ? styles.episodeThumbBlur : ""}
            />
          </Show>
        </div>
        <div class={styles.nextCopy}>
          <span class={styles.nextKicker}>
            {props.stillWatching ? "Still watching?" : "Next episode"}
          </span>
          <span class={styles.nextTitle}>{props.info.title}</span>
          <span class={styles.nextStatus}>
            {props.statusText !== undefined
              ? props.statusText
              : props.countdownSecs !== undefined
                ? props.stillWatching
                  ? `Closing in ${props.countdownSecs}s`
                  : `Playing in ${props.countdownSecs}s`
                : props.info.subtitle || "Ready"}
          </span>
        </div>
        <div class={styles.nextActions}>
          <button type="button" class={styles.nextActionBtn} onClick={props.onPlayNow}>
            <IconPlay size={17} />
            <span>{props.stillWatching ? "Continue" : "Play"}</span>
          </button>
          <Show when={resolvedExitLabel()}>
            <button
              type="button"
              class={`${styles.nextActionBtn} ${styles.nextActionExit}`}
              onClick={props.onExit ?? props.onDismiss}
            >
              <IconClose size={17} />
              <span>{resolvedExitLabel()}</span>
            </button>
          </Show>
        </div>
      </div>
      <Show when={props.countdownSecs !== undefined && !props.hideProgress}>
        <div class={styles.nextProgressTrack}>
          <span class={styles.nextProgressFill} style={{ width: `${countdownPct()}%` }} />
        </div>
      </Show>
    </div>
  );
}

/* --------------------------------------------------------------------------
 * Parental Guide Top-Left Warning Card (6s fade-in/out lifecycle)
 * -------------------------------------------------------------------------- */
export function ParentalGuideCard(props: {
  warnings: readonly ParentalWarning[];
  onComplete: () => void;
}) {
  createEffect(() => {
    if (props.warnings.length === 0) return;
    const timer = window.setTimeout(() => props.onComplete(), 6000);
    onCleanup(() => window.clearTimeout(timer));
  });

  return (
    <Show when={props.warnings.length > 0}>
      <aside class={styles.parentalGuide} aria-label="Parental guide">
        <div class={styles.parentalBar} />
        <div class={styles.parentalList}>
          <For each={props.warnings}>
            {(w) => (
              <div class={styles.parentalRow}>
                <span>{w.label}</span>
                <span class={styles.parentalSev}> · {w.severity}</span>
              </div>
            )}
          </For>
        </div>
      </aside>
    </Show>
  );
}

/* --------------------------------------------------------------------------
 * Submit Intro / Recap / Outro Timestamp Modal
 * -------------------------------------------------------------------------- */
export function SubmitIntroModal(props: {
  imdbId: string;
  season: number;
  episode: number;
  currentTimeSecs: number;
  onDispatch: (action: PlayerAction) => void;
  onNotify: (msg: string) => void;
  onClose: () => void;
}) {
  const [segment, setSegment] = createSignal<"intro" | "recap" | "outro">("intro");
  const [startText, setStartText] = createSignal(formatMmSs(props.currentTimeSecs));
  const [endText, setEndText] = createSignal(formatMmSs(props.currentTimeSecs + 60));
  const [submitting, setSubmitting] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  let disposed = false;

  onCleanup(() => {
    disposed = true;
  });

  const segmentIndex = (s: "intro" | "recap" | "outro") => (s === "intro" ? 0 : s === "recap" ? 1 : 2);

  const handleSubmit = async () => {
    if (submitting()) return;
    setError(null);
    const startSec = parseMmSs(startText());
    const endSec = parseMmSs(endText());
    if (startSec === null || endSec === null) {
      setError("Enter valid MM:SS timestamps.");
      return;
    }
    if (endSec <= startSec) {
      setError("End time must be greater than start time.");
      return;
    }
    setSubmitting(true);
    try {
      props.onDispatch({ type: "submitIntroStart", seconds: startSec });
      props.onDispatch({ type: "submitIntroEnd", seconds: endSec });
      await playerIpc.skipSubmitIntro({
        imdb_id: props.imdbId,
        season: props.season,
        episode: props.episode,
        start_sec: startSec,
        end_sec: endSec,
        start_ms: Math.round(startSec * 1000),
        end_ms: Math.round(endSec * 1000),
        segment_type: segment(),
      });
      if (disposed) return;
      props.onDispatch({ type: "submitIntroCommit" });
      props.onNotify(`Submitted ${segment()} timestamps`);
      props.onClose();
    } catch (err) {
      if (!disposed) setError(describePlayerError(err));
    } finally {
      if (!disposed) setSubmitting(false);
    }
  };

  return (
    <div
      class={styles.modalBackdrop}
      role="dialog"
      aria-modal="true"
      aria-label="Submit timestamps"
      onClick={(e) => {
        if (e.target === e.currentTarget) props.onClose();
      }}
    >
      <div class={styles.panelCard}>
        <div class={styles.panelHeader}>
          <h2 class={styles.panelTitle}>Submit Timestamps</h2>
          <button type="button" class={styles.btn} onClick={props.onClose}>
            <IconClose size={14} />
            <span>Close</span>
          </button>
        </div>

        <div class={styles.sectionBox}>
          <span class={styles.fieldLabel}>Segment Type</span>
          <div class={styles.segmentRow}>
            <For each={["intro", "recap", "outro"] as const}>
              {(seg) => (
                <button
                  type="button"
                  class={`${styles.segmentBtn} ${segment() === seg ? styles.segmentBtnSelected : ""}`}
                  onClick={() => {
                    setSegment(seg);
                    props.onDispatch({ type: "submitIntroSegment", segment: segmentIndex(seg) });
                  }}
                >
                  {seg[0].toUpperCase() + seg.slice(1)}
                </button>
              )}
            </For>
          </div>
        </div>

        <div class={styles.sectionBox}>
          <span class={styles.fieldLabel}>Start Time (MM:SS)</span>
          <div class={styles.rowBetween}>
            <input
              class={styles.textInput}
              type="text"
              value={startText()}
              onInput={(e) => setStartText(e.currentTarget.value)}
            />
            <button
              type="button"
              class={styles.btn}
              onClick={() => {
                setStartText(formatMmSs(props.currentTimeSecs));
                props.onDispatch({ type: "submitIntroStart", seconds: props.currentTimeSecs });
              }}
            >
              Capture
            </button>
          </div>
          <span class={styles.fieldLabel}>End Time (MM:SS)</span>
          <div class={styles.rowBetween}>
            <input
              class={styles.textInput}
              type="text"
              value={endText()}
              onInput={(e) => setEndText(e.currentTarget.value)}
            />
            <button
              type="button"
              class={styles.btn}
              onClick={() => {
                setEndText(formatMmSs(props.currentTimeSecs));
                props.onDispatch({ type: "submitIntroEnd", seconds: props.currentTimeSecs });
              }}
            >
              Capture
            </button>
          </div>
        </div>

        <Show when={error()}>
          {(err) => <div class={styles.errorText}>{err()}</div>}
        </Show>

        <div class={styles.modalActionsGrid}>
          <button type="button" class={styles.btn} onClick={props.onClose}>
            Cancel
          </button>
          <button
            type="button"
            class={`${styles.btn} ${styles.btnPrimary}`}
            disabled={submitting()}
            onClick={() => void handleSubmit()}
          >
            {submitting() ? "Submitting…" : "Submit"}
          </button>
        </div>
      </div>
    </div>
  );
}

/* --------------------------------------------------------------------------
 * P2P Streaming Consent Inline Dialog
 * -------------------------------------------------------------------------- */
export function P2pConsentModal(props: {
  onEnable: () => void;
  onCancel: () => void;
}) {
  return (
    <div
      class={styles.modalBackdrop}
      role="dialog"
      aria-modal="true"
      aria-label="P2P streaming consent"
    >
      <div class={styles.panelCard}>
        <div class={styles.panelHeader}>
          <h2 class={styles.panelTitle}>P2P Streaming</h2>
          <button type="button" class={styles.btn} onClick={props.onCancel}>
            <IconClose size={14} />
          </button>
        </div>
        <p style={{ margin: "0", "font-size": "13px", "line-height": "1.5", color: "var(--theme-text-secondary)" }}>
          This stream uses peer-to-peer BitTorrent transfer. Your IP address may be visible to swarm peers while playback is active. Enable P2P streaming for this session?
        </p>
        <div class={styles.modalActionsGrid}>
          <button type="button" class={styles.btn} onClick={props.onCancel}>
            Cancel
          </button>
          <button type="button" class={`${styles.btn} ${styles.btnPrimary}`} onClick={props.onEnable}>
            Enable P2P
          </button>
        </div>
      </div>
    </div>
  );
}
