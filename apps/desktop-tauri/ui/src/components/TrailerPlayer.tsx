import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { createEffect, createSignal, onCleanup, Show } from "solid-js";
import { isTauriRuntime } from "../core/ipc";
import {
  blitBgraToRgba,
  decodeTrailerFrameHeader,
  describePlayerError,
  normalizeTrailerMode,
  playerIpc,
  type TrailerStartResult,
} from "../core/playerIpc";
import { IconVolume, IconVolumeMuted } from "./player/PlayerIcons";
import styles from "./TrailerPlayer.module.css";

export interface TrailerPlayerProps {
  youtubeKeyOrUrl: string;
  isHover?: boolean;
  muted?: boolean;
  hideMuteButton?: boolean;
  onMutedChange?: (muted: boolean) => void;
  onPlaying?: () => void;
  onEnded?: () => void;
  onError?: (err: string) => void;
  class?: string;
}

export function TrailerPlayer(props: TrailerPlayerProps) {
  const [resolved, setResolved] = createSignal<TrailerStartResult | null>(null);
  const [ready, setReady] = createSignal(false);
  const [unavailable, setUnavailable] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [localMuted, setLocalMuted] = createSignal(props.muted ?? true);

  let videoRef: HTMLVideoElement | undefined;
  let canvasRef: HTMLCanvasElement | undefined;
  let activeMpvSession = false;

  // Keep local mute synced when parent controls muted prop.
  createEffect(() => {
    if (props.muted !== undefined) {
      setLocalMuted(props.muted);
    }
  });

  createEffect(() => {
    const muted = localMuted();
    if (videoRef) videoRef.muted = muted;
    if (activeMpvSession) {
      void playerIpc.trailerSetMuted(muted).catch((err) => {
        console.debug("trailerSetMuted failed:", describePlayerError(err));
      });
    }
  });

  createEffect(() => {
    if (!isTauriRuntime()) return;
    let disposed = false;
    let unlisten: UnlistenFn | undefined;
    void listen<{ muted?: boolean }>("trailer:muted", (event) => {
      if (disposed || !activeMpvSession) return;
      if (typeof event.payload?.muted === "boolean" && event.payload.muted !== localMuted()) {
        setLocalMuted(event.payload.muted);
        props.onMutedChange?.(event.payload.muted);
      }
    })
      .then((fn) => {
        if (disposed) fn();
        else unlisten = fn;
      })
      .catch(() => {
        // Non-fatal in headless hosts.
      });
    onCleanup(() => {
      disposed = true;
      unlisten?.();
    });
  });

  createEffect(() => {
    const key = props.youtubeKeyOrUrl.trim();
    const isHover = Boolean(props.isHover);
    setResolved(null);
    setReady(false);
    setUnavailable(false);
    setError(null);
    activeMpvSession = false;

    if (!key) {
      setUnavailable(true);
      return;
    }

    let disposed = false;
    let openedEmbedded = false;
    let sessionGen: number | undefined;
    let lastSeq = -1;
    let cachedImageData: ImageData | null = null;
    let cachedCtx: CanvasRenderingContext2D | null = null;
    let playingFired = false;

    const handleBinaryFrame = (bytes: Uint8Array) => {
      if (disposed) return;
      const header = decodeTrailerFrameHeader(bytes);
      if (!header) return;
      // Drop stale or duplicate frames across rapid hover cycles.
      if (header.seq <= lastSeq) return;
      lastSeq = header.seq;

      const canvas = canvasRef;
      if (!canvas) return;
      if (canvas.width !== header.width || canvas.height !== header.height) {
        canvas.width = header.width;
        canvas.height = header.height;
        cachedImageData = null;
      }
      if (!cachedCtx) {
        cachedCtx = canvas.getContext("2d", { alpha: false });
        if (!cachedCtx) return;
      }
      if (!cachedImageData) {
        cachedImageData = cachedCtx.createImageData(header.width, header.height);
      }

      blitBgraToRgba(bytes, header.payloadOffset, cachedImageData.data, header.width * header.height);
      cachedCtx.putImageData(cachedImageData, 0, 0);

      if (!playingFired) {
        playingFired = true;
        setReady(true);
        props.onPlaying?.();
      }
    };

    const start = async () => {
      try {
        const res = await playerIpc.trailerResolve(key, isHover);
        if (disposed) return;
        const mode = normalizeTrailerMode(res.mode);
        if (mode === "unavailable" || (mode === "html5" && !res.video_url)) {
          setUnavailable(true);
          if (res.reason) props.onError?.(res.reason);
          return;
        }
        setResolved(res);

        if (mode === "mpv") {
          const openRes = await playerIpc.trailerOpenEmbedded(
            key,
            localMuted(),
            handleBinaryFrame,
          );
          if (disposed) {
            void playerIpc.trailerClose(openRes.session_gen).catch((err) => {
              console.debug("trailerClose after dispose:", describePlayerError(err));
            });
            return;
          }
          openedEmbedded = true;
          sessionGen = openRes.session_gen;
          activeMpvSession = true;
          if (normalizeTrailerMode(openRes.mode) === "unavailable") {
            openedEmbedded = false;
            activeMpvSession = false;
            setUnavailable(true);
            setResolved(null);
            if (openRes.reason) props.onError?.(openRes.reason);
            void playerIpc.trailerClose(sessionGen).catch((err) => {
              console.debug("trailerClose unavailable:", describePlayerError(err));
            });
            sessionGen = undefined;
          } else if (openRes.reason) {
            setError(openRes.reason);
            props.onError?.(openRes.reason);
          }
        }
      } catch (err) {
        if (!disposed) {
          const msg = describePlayerError(err);
          setError(msg);
          props.onError?.(msg);
        }
      }
    };

    void start();

    onCleanup(() => {
      disposed = true;
      cachedImageData = null;
      cachedCtx = null;
      if (videoRef) {
        videoRef.pause();
        videoRef.removeAttribute("src");
        videoRef.load();
      }
      if (openedEmbedded) {
        openedEmbedded = false;
        activeMpvSession = false;
        const gen = sessionGen;
        sessionGen = undefined;
        void playerIpc.trailerClose(gen).catch((err) => {
          console.debug("trailerClose cleanup:", describePlayerError(err));
        });
      }
    });
  });

  const html5Url = () => {
    const res = resolved();
    if (!res || normalizeTrailerMode(res.mode) !== "html5") return null;
    return res.video_url;
  };

  const toggleMute = (e: MouseEvent) => {
    e.stopPropagation();
    const next = !localMuted();
    setLocalMuted(next);
    props.onMutedChange?.(next);
  };

  return (
    <Show when={!unavailable()}>
      <div class={`${styles.container} ${props.class ?? ""}`}>
        <Show when={html5Url()}>
          {(src) => (
            <video
              ref={videoRef}
              class={`${styles.mediaLayer} ${ready() ? styles.mediaReady : ""}`}
              src={src()}
              autoplay
              playsinline
              muted={localMuted()}
              onCanPlay={() => {
                setReady(true);
                props.onPlaying?.();
              }}
              onEnded={() => props.onEnded?.()}
              onError={() => {
                const msg = "Failed to play HTML5 trailer stream.";
                setError(msg);
                props.onError?.(msg);
              }}
            />
          )}
        </Show>

        <Show when={resolved() && normalizeTrailerMode(resolved()!.mode) === "mpv"}>
          <canvas
            ref={canvasRef}
            class={`${styles.mediaLayer} ${ready() ? styles.mediaReady : ""}`}
            aria-label="Trailer video"
          />
        </Show>

        <Show when={!props.hideMuteButton && ready() && !error()}>
          <button
            type="button"
            class={styles.muteBtn}
            aria-label={localMuted() ? "Unmute trailer" : "Mute trailer"}
            onClick={toggleMute}
          >
            <Show when={localMuted()} fallback={<IconVolume size={15} />}>
              <IconVolumeMuted size={15} />
            </Show>
          </button>
        </Show>

        <Show when={error()}>
          {(msg) => (
            <div class={styles.errorOverlay} role="alert">
              <span>{msg()}</span>
            </div>
          )}
        </Show>
      </div>
    </Show>
  );
}
