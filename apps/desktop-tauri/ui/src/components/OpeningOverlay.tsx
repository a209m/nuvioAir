import { createEffect, createMemo, createSignal, Show } from "solid-js";
import type { FormattedStreamError } from "../core/streamLaunchHelpers";
import { NuvioLoadingSpinner } from "./NuvioLoadingSpinner";
import { IconClose, IconExitFullscreen, IconFullscreen } from "./player/PlayerIcons";
import styles from "./OpeningOverlay.module.css";

export interface OpeningOverlayProps {
  visible: boolean;
  artworkUrl?: string | null;
  logoUrl?: string | null;
  title?: string | null;
  message?: string | null;
  progress?: number | null;
  error?: FormattedStreamError | null;
  isFullscreen?: boolean;
  closeLabel?: string;
  onToggleFullscreen?: () => void;
  onClose: () => void;
  onRetry?: () => void;
}

function clampProgress(value: number | null | undefined): number | null {
  if (value == null || !Number.isFinite(value)) return null;
  return Math.min(1, Math.max(0, value));
}

export function OpeningOverlay(props: OpeningOverlayProps) {
  const [artworkLoaded, setArtworkLoaded] = createSignal(false);
  const [artworkInstant, setArtworkInstant] = createSignal(false);
  const [artworkFailed, setArtworkFailed] = createSignal(false);
  const [logoLoaded, setLogoLoaded] = createSignal(false);
  const [logoFailed, setLogoFailed] = createSignal(false);

  let prevArtworkUrl: string | undefined;
  let prevLogoUrl: string | undefined;

  createEffect(() => {
    const next = props.artworkUrl?.trim() || undefined;
    if (next === prevArtworkUrl) return;
    prevArtworkUrl = next;
    setArtworkLoaded(false);
    setArtworkInstant(false);
    setArtworkFailed(false);
  });

  createEffect(() => {
    const next = props.logoUrl?.trim() || undefined;
    if (next === prevLogoUrl) return;
    prevLogoUrl = next;
    setLogoLoaded(false);
    setLogoFailed(false);
  });

  const attachArtworkRef = (el: HTMLImageElement) => {
    const checkComplete = () => {
      if (el.complete && el.naturalWidth > 0) {
        setArtworkInstant(true);
        setArtworkLoaded(true);
      }
    };
    checkComplete();
    queueMicrotask(checkComplete);
  };

  const attachLogoRef = (el: HTMLImageElement) => {
    const checkComplete = () => {
      if (el.complete && el.naturalWidth > 0) {
        setLogoLoaded(true);
      }
    };
    checkComplete();
    queueMicrotask(checkComplete);
  };

  const activeArtwork = createMemo(() => {
    const url = props.artworkUrl?.trim();
    return url && !artworkFailed() ? url : null;
  });

  const activeLogo = createMemo(() => {
    const url = props.logoUrl?.trim();
    return url && !logoFailed() ? url : null;
  });

  const normalizedProgress = createMemo(() => clampProgress(props.progress));
  const progressActive = createMemo(() => normalizedProgress() !== null);
  const progressPct = createMemo(() => `${(normalizedProgress() ?? 0) * 100}%`);
  const fillClipPath = createMemo(() => {
    const remaining = 100 - (normalizedProgress() ?? 0) * 100;
    return `inset(0 ${remaining}% 0 0)`;
  });
  const trimmedTitle = createMemo(() => props.title?.trim() || "");
  const trimmedMessage = createMemo(() => props.message?.trim() || "");
  const showHorizontalBar = createMemo(() => progressActive() && !activeLogo());

  return (
    <Show when={props.visible}>
      <div
        class={`${styles.overlay} ${activeArtwork() ? styles.hasArtwork : ""} ${
          artworkLoaded() ? styles.artworkLoaded : ""
        } ${props.error ? styles.overlayError : ""}`}
        role={props.error ? "alertdialog" : "status"}
        aria-modal={props.error ? "true" : undefined}
        aria-live={props.error ? undefined : "polite"}
        aria-label={props.error ? props.error.title : trimmedTitle() || "Loading stream"}
        data-focus-zone="overlay"
      >
        <Show when={activeArtwork()}>
          {(src) => (
            <>
              <img
                ref={attachArtworkRef}
                src={src()}
                alt=""
                aria-hidden="true"
                class={`${styles.artwork} ${
                  artworkInstant()
                    ? styles.artworkInstant
                    : artworkLoaded()
                      ? styles.artworkLoadedImg
                      : ""
                }`}
                onLoad={() => setArtworkLoaded(true)}
                onError={() => setArtworkFailed(true)}
              />
              <div
                class={`${styles.scrim} ${props.error ? styles.scrimError : ""}`}
                aria-hidden="true"
              />
            </>
          )}
        </Show>

        <div class={styles.actions}>
          <Show when={props.onToggleFullscreen}>
            {(toggle) => (
              <button
                type="button"
                class={styles.actionBtn}
                aria-label={props.isFullscreen ? "Exit fullscreen" : "Enter fullscreen"}
                title={props.isFullscreen ? "Exit fullscreen" : "Fullscreen"}
                onClick={() => toggle()()}
              >
                <Show when={props.isFullscreen} fallback={<IconFullscreen />}>
                  <IconExitFullscreen />
                </Show>
              </button>
            )}
          </Show>
          <button
            type="button"
            class={styles.actionBtn}
            data-focus-id="opening-close"
            aria-label={props.closeLabel ?? (props.error ? "Go back" : "Cancel loading")}
            title={props.closeLabel ?? (props.error ? "Go back" : "Cancel")}
            onClick={props.onClose}
          >
            <IconClose />
          </button>
        </div>

        <Show
          when={!props.error}
          fallback={
            <div class={styles.errorContent}>
              <h2 class={styles.errorTitle}>{props.error?.title}</h2>
              <p class={styles.errorMessage}>{props.error?.detail}</p>
              <div class={styles.errorActions}>
                <Show when={props.error?.canRetry && props.onRetry}>
                  <button
                    type="button"
                    class={styles.errorPrimaryBtn}
                    data-focus-id="opening-retry"
                    onClick={() => props.onRetry?.()}
                  >
                    Try again
                  </button>
                </Show>
                <button
                  type="button"
                  class={styles.errorSecondaryBtn}
                  data-focus-id="opening-back"
                  onClick={props.onClose}
                >
                  Go back
                </button>
              </div>
            </div>
          }
        >
          <div class={styles.heroAnchor}>
            <Show
              when={activeLogo()}
              fallback={
                <Show
                  when={trimmedTitle()}
                  fallback={
                    <div class={styles.spinnerWrap}>
                      <NuvioLoadingSpinner size={54} label="Loading stream" />
                    </div>
                  }
                >
                  <h2 class={styles.title}>{trimmedTitle()}</h2>
                </Show>
              }
            >
              {(logoSrc) => (
                <div class={styles.logoSlot}>
                  <img
                    ref={attachLogoRef}
                    src={logoSrc()}
                    alt={trimmedTitle()}
                    class={`${styles.logoImg} ${logoLoaded() ? styles.logoReady : ""} ${
                      progressActive() ? styles.logoBaseDim : styles.logoPulse
                    }`}
                    onLoad={() => setLogoLoaded(true)}
                    onError={() => setLogoFailed(true)}
                  />
                  <Show when={progressActive()}>
                    <img
                      src={logoSrc()}
                      alt=""
                      aria-hidden="true"
                      class={`${styles.logoFillImg} ${logoLoaded() ? styles.logoReady : ""}`}
                      style={{ "clip-path": fillClipPath() }}
                    />
                  </Show>
                </div>
              )}
            </Show>

            <Show when={trimmedMessage() || showHorizontalBar()}>
              <div class={styles.statusSlot}>
                <Show when={trimmedMessage()}>
                  <p class={styles.statusMessage}>{trimmedMessage()}</p>
                </Show>
                <Show when={showHorizontalBar()}>
                  <div
                    class={styles.progressTrack}
                    role="progressbar"
                    aria-valuemin={0}
                    aria-valuemax={100}
                    aria-valuenow={Math.round((normalizedProgress() ?? 0) * 100)}
                    aria-label="Stream loading progress"
                  >
                    <div class={styles.progressBar} style={{ width: progressPct() }} />
                  </div>
                </Show>
              </div>
            </Show>
          </div>
        </Show>
      </div>
    </Show>
  );
}
