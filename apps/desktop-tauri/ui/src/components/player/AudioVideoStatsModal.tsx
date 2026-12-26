import { createSignal, For, onCleanup, onMount, Show } from "solid-js";
import { IconCheck, IconClose } from "../../core/icons";
import {
  DEINTERLACE_MODES,
  describePlayerError,
  formatBytesCompact,
  NIGHT_MODES,
  playerIpc,
  RESIZE_MODES,
  resizeModeLabel,
  SCREENSHOT_MODES,
  type DeinterlaceMode,
  type NightMode,
  type PlayerAction,
  type PlayerStreamInfo,
  type PlayerTrackItem,
  type ResizeMode,
  type ScreenshotMode,
} from "../../core/playerIpc";
import type { TelemetrySnapshot } from "../../core/types";
import {
  IconCamera,
  IconCheck as PlayerCheckIcon,
  IconStepBack,
  IconStepForward,
} from "./PlayerIcons";
import styles from "./PlayerModals.module.css";

function displayAudioLanguage(code?: string): string {
  const norm = String(code || "")
    .trim()
    .toLowerCase()
    .replace(/_/g, "-");
  if (!norm || norm === "und") return "";
  try {
    const locale = (typeof document !== "undefined" && document.documentElement.lang) || "en";
    const dn = new Intl.DisplayNames([locale], { type: "language" });
    return dn.of(norm) || norm.toUpperCase();
  } catch {
    return norm.toUpperCase();
  }
}

/* Upstream verbatim #audioModal bottom-left rail */
export function AudioTracksRailModal(props: {
  audioTracks: readonly PlayerTrackItem[];
  activeAudioId: number | null;
  onSelectAudioTrack: (id: number) => void;
  onClose: () => void;
}) {
  return (
    <div
      class={`${styles.railBackdrop} ${styles.railBackdropBottom}`}
      role="dialog"
      aria-modal="true"
      aria-label="Audio tracks"
      onClick={(e) => {
        if (e.target === e.currentTarget) props.onClose();
      }}
    >
      <div class={`${styles.railPanel} ${styles.audioRailPanel}`}>
        <h2 class={styles.railHeaderTitle}>Audio Tracks</h2>
        <div class={styles.audioRailList}>
          <For each={props.audioTracks}>
            {(track) => {
              const selected = () =>
                props.activeAudioId !== null ? props.activeAudioId === track.id : Boolean(track.selected);
              const langLabel = () => displayAudioLanguage(track.language);
              return (
                <button
                  type="button"
                  class={`${styles.listRow} ${styles.audioRailRow} ${selected() ? styles.listRowActive : ""}`}
                  onClick={() => {
                    props.onSelectAudioTrack(track.id);
                    props.onClose();
                  }}
                >
                  <span class={styles.audioTrackCopy}>
                    <span class={styles.audioTrackName}>
                      {track.label || langLabel() || `Track ${track.index + 1}`}
                    </span>
                    <Show when={langLabel()}>
                      <span class={styles.audioTrackLang}>{langLabel()}</span>
                    </Show>
                  </span>
                  <PlayerCheckIcon size={21} class={styles.audioTrackCheck} />
                </button>
              );
            }}
          </For>
          <Show when={props.audioTracks.length === 0}>
            <div class={styles.emptyText}>No audio tracks available</div>
          </Show>
        </div>
      </div>
    </div>
  );
}

const RAIL_SPEED_OPTIONS: readonly { value: number; label: string }[] = [
  { value: 0.25, label: "0.25x" },
  { value: 0.5, label: "0.5x" },
  { value: 0.75, label: "0.75x" },
  { value: 1.0, label: "1x" },
  { value: 1.25, label: "1.25x" },
  { value: 1.5, label: "1.5x" },
  { value: 1.75, label: "1.75x" },
  { value: 2.0, label: "2x" },
];

/* Upstream verbatim #speedModal bottom-left rail */
export function SpeedRailModal(props: {
  speed: number;
  onSelectSpeed: (speed: number) => void;
  onClose: () => void;
}) {
  return (
    <div
      class={`${styles.railBackdrop} ${styles.railBackdropBottom}`}
      role="dialog"
      aria-modal="true"
      aria-label="Playback speed"
      onClick={(e) => {
        if (e.target === e.currentTarget) props.onClose();
      }}
    >
      <div class={`${styles.railPanel} ${styles.audioRailPanel}`}>
        <h2 class={styles.railHeaderTitle}>Playback Speed</h2>
        <div class={styles.audioRailList}>
          <For each={RAIL_SPEED_OPTIONS}>
            {(opt) => {
              const selected = () => Math.abs((props.speed || 1) - opt.value) < 0.05;
              return (
                <button
                  type="button"
                  class={`${styles.listRow} ${styles.audioRailRow} ${selected() ? styles.listRowActive : ""}`}
                  onClick={() => {
                    props.onSelectSpeed(opt.value);
                    props.onClose();
                  }}
                >
                  <span class={styles.speedRailLabel}>{opt.label}</span>
                  <PlayerCheckIcon size={21} class={styles.audioTrackCheck} />
                </button>
              );
            }}
          </For>
        </div>
      </div>
    </div>
  );
}

export type AvsTab = "audio" | "video" | "stats";

interface AudioVideoStatsModalProps {
  initialTab?: AvsTab;
  telemetry: TelemetrySnapshot;
  audioTracks: readonly PlayerTrackItem[];
  activeAudioId: number | null;
  audioDelayMs: number;
  audioAmpDb: number;
  nightMode: NightMode;
  centerMix: boolean;
  resizeMode: ResizeMode;
  deinterlace: DeinterlaceMode;
  zoom: number;
  panX: number;
  panY: number;
  statsOverlayOpen: boolean;
  onSelectAudioTrack: (id: number) => void;
  onAudioDelayChange: (ms: number) => void;
  onAudioAmpChange: (db: number) => void;
  onNightModeChange: (mode: NightMode) => void;
  onCenterMixChange: (enabled: boolean) => void;
  onResizeModeChange: (mode: ResizeMode) => void;
  onDeinterlaceChange: (mode: DeinterlaceMode) => void;
  onZoomChange: (zoom: number) => void;
  onPanChange: (x: number, y: number) => void;
  onToggleRtxVsr: () => void;
  onToggleRtxHdr: () => void;
  onToggleStatsHud: () => void;
  onScreenshot: (mode: ScreenshotMode) => void;
  onDispatch: (action: PlayerAction) => void;
  onClose: () => void;
}

export function AudioVideoStatsModal(props: AudioVideoStatsModalProps) {
  const [tab, setTab] = createSignal<AvsTab>(props.initialTab ?? "audio");
  const [streamInfo, setStreamInfo] = createSignal<PlayerStreamInfo | null>(null);
  const [infoError, setInfoError] = createSignal<string | null>(null);

  let disposed = false;
  let pollTimer: number | undefined;

  const refreshInfo = async () => {
    try {
      const info = await playerIpc.playerGetStreamInfo();
      if (!disposed) {
        setStreamInfo(info);
        setInfoError(null);
      }
    } catch (err) {
      if (!disposed) setInfoError(describePlayerError(err));
    }
  };

  onMount(() => {
    void refreshInfo();
    pollTimer = window.setInterval(() => void refreshInfo(), 1000);
  });

  onCleanup(() => {
    disposed = true;
    if (pollTimer !== undefined) window.clearInterval(pollTimer);
  });

  const statRows = () => {
    const info = streamInfo();
    const t = props.telemetry;
    return [
      { label: "Video Output", value: info?.vo || t.vo || "—" },
      { label: "Audio Output", value: info?.ao || "—" },
      { label: "HW Decode", value: info?.hwdec_current || t.hwdec || "—" },
      { label: "Gamma / HDR", value: info?.dolby_vision_profile ? `DV ${info.dolby_vision_profile}` : info?.hdr ? `HDR (${info.gamma || t.gamma})` : info?.gamma || t.gamma || "SDR" },
      { label: "Resolution", value: info && info.width > 0 ? `${info.width}×${info.height}` : "—" },
      { label: "FPS", value: (info?.fps || t.fps) > 0 ? `${(info?.fps || t.fps).toFixed(2)}` : "—" },
      { label: "Dropped Frames", value: String(info?.dropped_frames ?? t.dropped_frames) },
      { label: "Bitrate", value: info && info.bitrate > 0 ? `${(info.bitrate / 1_000_000).toFixed(2)} Mbps` : "—" },
      { label: "Video Codec", value: info?.video_codec || "—" },
      { label: "Pixel Format", value: info?.pixel_format || "—" },
      { label: "Audio Codec", value: info?.audio_codec || "—" },
      { label: "Audio Layout", value: info && info.audio_channels > 0 ? `${info.audio_channels}ch · ${Math.round(info.audio_sample_rate / 1000)} kHz` : "—" },
      { label: "Subtitle Codec", value: info?.subtitle_codec || "—" },
      { label: "Demuxer Cache", value: info ? `${info.cache_duration.toFixed(1)}s · ${formatBytesCompact(info.demuxer_cache_bytes)}` : "—" },
    ];
  };

  return (
    <div
      class={styles.sideBackdrop}
      role="dialog"
      aria-modal="true"
      aria-label="Audio, Video and Stats"
      onClick={(e) => {
        if (e.target === e.currentTarget) props.onClose();
      }}
    >
      <div class={styles.sidePanel}>
        <div class={styles.panelHeader}>
          <h2 class={styles.panelTitle}>Audio &amp; Video</h2>
          <button type="button" class={styles.btn} onClick={props.onClose}>
            <IconClose size={14} />
            <span>Close</span>
          </button>
        </div>

        <div class={styles.tabBar} role="tablist">
          <For each={["audio", "video", "stats"] as AvsTab[]}>
            {(id) => (
              <button
                type="button"
                role="tab"
                aria-selected={tab() === id}
                class={`${styles.tabBarBtn} ${tab() === id ? styles.tabBarBtnActive : ""}`}
                onClick={() => setTab(id)}
              >
                {id === "audio" ? "Audio" : id === "video" ? "Video & RTX" : "Stats"}
              </button>
            )}
          </For>
        </div>

        <div class={styles.scrollList}>
          <Show when={tab() === "audio"}>
            <div class={styles.sectionBox}>
              <span class={styles.fieldLabel}>Audio Track</span>
              <For each={props.audioTracks}>
                {(track) => (
                  <button
                    type="button"
                    class={`${styles.listRow} ${props.activeAudioId === track.id ? styles.listRowActive : ""}`}
                    onClick={() => props.onSelectAudioTrack(track.id)}
                  >
                    <div class={styles.listRowText}>
                      <span class={styles.listRowPrimary}>{track.label}</span>
                      <span class={styles.listRowMeta}>
                        {[track.language, track.codec].filter(Boolean).join(" · ") || `Track ${track.id}`}
                      </span>
                    </div>
                    <Show when={props.activeAudioId === track.id}>
                      <IconCheck size={14} />
                    </Show>
                  </button>
                )}
              </For>
              <Show when={props.audioTracks.length === 0}>
                <div class={styles.emptyText}>No alternate audio tracks detected.</div>
              </Show>
            </div>

            <div class={styles.sectionBox}>
              <div class={styles.rowBetween}>
                <span class={styles.fieldLabel}>Audio Delay</span>
                <span class={styles.monoValue}>{props.audioDelayMs} ms</span>
              </div>
              <input
                class={styles.slider}
                type="range"
                min={-5000}
                max={5000}
                step={50}
                value={props.audioDelayMs}
                aria-label="Audio delay milliseconds"
                onInput={(e) => props.onAudioDelayChange(Number(e.currentTarget.value))}
              />
              <div class={styles.rowBetween}>
                <button
                  type="button"
                  class={styles.btn}
                  onClick={() => props.onAudioDelayChange(props.audioDelayMs - 50)}
                >
                  −50ms
                </button>
                <button type="button" class={styles.btn} onClick={() => props.onAudioDelayChange(0)}>
                  Reset
                </button>
                <button
                  type="button"
                  class={styles.btn}
                  onClick={() => props.onAudioDelayChange(props.audioDelayMs + 50)}
                >
                  +50ms
                </button>
              </div>
            </div>

            <div class={styles.sectionBox}>
              <div class={styles.rowBetween}>
                <span class={styles.fieldLabel}>Audio Boost</span>
                <span class={styles.monoValue}>+{props.audioAmpDb.toFixed(1)} dB</span>
              </div>
              <input
                class={styles.slider}
                type="range"
                min={0}
                max={12}
                step={0.5}
                value={props.audioAmpDb}
                aria-label="Audio amplification decibels"
                onInput={(e) => props.onAudioAmpChange(Number(e.currentTarget.value))}
              />
            </div>

            <div class={styles.sectionBox}>
              <span class={styles.fieldLabel}>Night Mode (Dynamic Compression)</span>
              <div class={styles.chipRow}>
                <For each={NIGHT_MODES}>
                  {(m) => (
                    <button
                      type="button"
                      class={`${styles.chip} ${props.nightMode === m ? styles.chipSelected : ""}`}
                      onClick={() => props.onNightModeChange(m)}
                    >
                      {m[0].toUpperCase() + m.slice(1)}
                    </button>
                  )}
                </For>
              </div>
              <div class={styles.rowBetween}>
                <span class={styles.fieldLabel}>Center Mix (Dialogue Boost)</span>
                <button
                  type="button"
                  class={`${styles.btn} ${props.centerMix ? styles.btnActive : ""}`}
                  onClick={() => props.onCenterMixChange(!props.centerMix)}
                >
                  {props.centerMix ? "On" : "Off"}
                </button>
              </div>
            </div>
          </Show>

          <Show when={tab() === "video"}>
            <div class={styles.sectionBox}>
              <span class={styles.fieldLabel}>Aspect / Resize Mode</span>
              <div class={styles.chipRow}>
                <For each={RESIZE_MODES}>
                  {(m) => (
                    <button
                      type="button"
                      class={`${styles.chip} ${props.resizeMode === m ? styles.chipSelected : ""}`}
                      onClick={() => props.onResizeModeChange(m)}
                    >
                      {resizeModeLabel(m)}
                    </button>
                  )}
                </For>
              </div>
            </div>

            <div class={styles.sectionBox}>
              <span class={styles.fieldLabel}>Deinterlace</span>
              <div class={styles.chipRow}>
                <For each={DEINTERLACE_MODES}>
                  {(m) => (
                    <button
                      type="button"
                      class={`${styles.chip} ${props.deinterlace === m ? styles.chipSelected : ""}`}
                      onClick={() => props.onDeinterlaceChange(m)}
                    >
                      {m[0].toUpperCase() + m.slice(1)}
                    </button>
                  )}
                </For>
              </div>
            </div>

            <div class={styles.sectionBox}>
              <div class={styles.rowBetween}>
                <span class={styles.fieldLabel}>Zoom</span>
                <span class={styles.monoValue}>{props.zoom.toFixed(2)}</span>
              </div>
              <input
                class={styles.slider}
                type="range"
                min={-0.5}
                max={2}
                step={0.05}
                value={props.zoom}
                aria-label="Video zoom"
                onInput={(e) => props.onZoomChange(Number(e.currentTarget.value))}
              />
              <div class={styles.rowBetween}>
                <span class={styles.fieldLabel}>Pan X</span>
                <span class={styles.monoValue}>{props.panX.toFixed(2)}</span>
              </div>
              <input
                class={styles.slider}
                type="range"
                min={-1}
                max={1}
                step={0.05}
                value={props.panX}
                aria-label="Video pan X"
                onInput={(e) => props.onPanChange(Number(e.currentTarget.value), props.panY)}
              />
              <div class={styles.rowBetween}>
                <span class={styles.fieldLabel}>Pan Y</span>
                <span class={styles.monoValue}>{props.panY.toFixed(2)}</span>
              </div>
              <input
                class={styles.slider}
                type="range"
                min={-1}
                max={1}
                step={0.05}
                value={props.panY}
                aria-label="Video pan Y"
                onInput={(e) => props.onPanChange(props.panX, Number(e.currentTarget.value))}
              />
              <button
                type="button"
                class={styles.btn}
                onClick={() => {
                  props.onZoomChange(0);
                  props.onPanChange(0, 0);
                }}
              >
                Reset Zoom &amp; Pan
              </button>
            </div>

            <div class={styles.sectionBox}>
              <span class={styles.fieldLabel}>NVIDIA RTX Enhancements</span>
              <div class={styles.rowBetween}>
                <button
                  type="button"
                  class={`${styles.btn} ${props.telemetry.rtx_vsr ? styles.btnPrimary : ""}`}
                  onClick={props.onToggleRtxVsr}
                >
                  RTX VSR: {props.telemetry.rtx_vsr ? "On" : "Off"}
                </button>
                <button
                  type="button"
                  class={`${styles.btn} ${props.telemetry.rtx_hdr ? styles.btnPrimary : ""}`}
                  onClick={props.onToggleRtxHdr}
                >
                  RTX HDR: {props.telemetry.rtx_hdr ? "On" : "Off"}
                </button>
              </div>
            </div>

            <div class={styles.sectionBox}>
              <span class={styles.fieldLabel}>Screenshot &amp; Frame Step</span>
              <div class={styles.chipRow}>
                <For each={SCREENSHOT_MODES}>
                  {(mode) => (
                    <button
                      type="button"
                      class={styles.btn}
                      onClick={() => props.onScreenshot(mode)}
                    >
                      <IconCamera size={13} />
                      <span>{mode[0].toUpperCase() + mode.slice(1)}</span>
                    </button>
                  )}
                </For>
              </div>
              <div class={styles.rowBetween}>
                <button
                  type="button"
                  class={styles.btn}
                  onClick={() => props.onDispatch({ type: "frameBackStep" })}
                >
                  <IconStepBack size={13} />
                  <span>Frame Back (,)</span>
                </button>
                <button
                  type="button"
                  class={styles.btn}
                  onClick={() => props.onDispatch({ type: "frameStep" })}
                >
                  <span>Frame Next (.)</span>
                  <IconStepForward size={13} />
                </button>
              </div>
            </div>
          </Show>

          <Show when={tab() === "stats"}>
            <div class={styles.rowBetween}>
              <span class={styles.fieldLabel}>Live Stream Telemetry</span>
              <button
                type="button"
                class={`${styles.btn} ${props.statsOverlayOpen ? styles.btnActive : ""}`}
                onClick={props.onToggleStatsHud}
              >
                {props.statsOverlayOpen ? "Hide HUD (I)" : "Pin HUD (I)"}
              </button>
            </div>
            <Show when={infoError()}>
              {(err) => <div class={styles.errorText}>{err()}</div>}
            </Show>
            <div class={styles.statsGrid}>
              <For each={statRows()}>
                {(row) => (
                  <div class={styles.statCell}>
                    <span class={styles.statLabel}>{row.label}</span>
                    <span class={styles.statVal}>{row.value}</span>
                  </div>
                )}
              </For>
            </div>
          </Show>
        </div>
      </div>
    </div>
  );
}

export function StatsHudOverlay(props: { telemetry: TelemetrySnapshot }) {
  const [info, setInfo] = createSignal<PlayerStreamInfo | null>(null);
  let disposed = false;

  onMount(() => {
    const tick = () => {
      void playerIpc.playerGetStreamInfo().then(
        (res) => {
          if (!disposed) setInfo(res);
        },
        () => {
          // Keep telemetry fallback when playerGetStreamInfo is unavailable.
        },
      );
    };
    tick();
    const timer = window.setInterval(tick, 1000);
    onCleanup(() => {
      disposed = true;
      window.clearInterval(timer);
    });
  });

  return (
    <aside class={styles.floatingStatsHud} aria-label="Playback stats overlay">
      <div class={styles.hudRow}>
        <span class={styles.hudKey}>VO / HW</span>
        <span class={styles.hudVal}>
          {info()?.vo || props.telemetry.vo || "—"} / {info()?.hwdec_current || props.telemetry.hwdec || "—"}
        </span>
      </div>
      <div class={styles.hudRow}>
        <span class={styles.hudKey}>Video</span>
        <span class={styles.hudVal}>
          {info()?.width ? `${info()!.width}×${info()!.height}` : "—"} · {info()?.video_codec || "—"}
        </span>
      </div>
      <div class={styles.hudRow}>
        <span class={styles.hudKey}>Audio</span>
        <span class={styles.hudVal}>
          {info()?.audio_codec || "—"} {info()?.audio_channels ? `${info()!.audio_channels}ch` : ""}
        </span>
      </div>
      <div class={styles.hudRow}>
        <span class={styles.hudKey}>FPS / Drop</span>
        <span class={styles.hudVal}>
          {(info()?.fps || props.telemetry.fps).toFixed(2)} / {info()?.dropped_frames ?? props.telemetry.dropped_frames}
        </span>
      </div>
      <div class={styles.hudRow}>
        <span class={styles.hudKey}>Gamma</span>
        <span class={styles.hudVal}>
          {info()?.dolby_vision_profile ? `DV ${info()!.dolby_vision_profile}` : info()?.gamma || props.telemetry.gamma || "—"}
        </span>
      </div>
      <div class={styles.hudRow}>
        <span class={styles.hudKey}>Cache</span>
        <span class={styles.hudVal}>
          {info() ? `${info()!.cache_duration.toFixed(1)}s · ${formatBytesCompact(info()!.demuxer_cache_bytes)}` : "—"}
        </span>
      </div>
    </aside>
  );
}
