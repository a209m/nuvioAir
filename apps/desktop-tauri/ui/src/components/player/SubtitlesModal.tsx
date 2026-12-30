import { createEffect, createMemo, createSignal, For, onCleanup, onMount, Show } from "solid-js";
import { IconCheck, IconClose, IconPlus, IconRefresh, IconTrash } from "../../core/icons";
import { isTauriRuntime, normalizeError } from "../../core/ipc";
import { onPackProgress, type PackProgressEvent } from "../../core/mediaEnginesIpc";
import {
  autosyncCancel,
  autosyncGetSettings,
  autosyncInstallAsr,
  autosyncRemoveAsr,
  autosyncRun,
  autosyncSetSettings,
  type AudioSyncSamplingMode,
  type AutoSyncRunResultDto,
  type AutoSyncSettingsDto,
  type AutoSyncSettingsPatch,
} from "../../core/phase78Ipc";
import {
  applyArgbAlpha,
  argbToCssColor,
  DEFAULT_SUBTITLE_STYLE,
  describePlayerError,
  extractArgbAlphaPct,
  formatSubtitleDelayMs,
  playerIpc,
  resolveSubtitleFontUrl,
  SUBTITLE_BG_SWATCHES,
  SUBTITLE_COLOR_SWATCHES,
  SUBTITLE_OUTLINE_SWATCHES,
  type AutoSyncCueItem,
  type OnlineSubtitle,
  type PlayerAction,
  type PlayerTrackItem,
  type SubtitleFont,
  type SubtitleStyle,
} from "../../core/playerIpc";
import styles from "./PlayerModals.module.css";

interface SubtitlesModalProps {
  embeddedTracks: readonly PlayerTrackItem[];
  activePrimaryId: number | null;
  activeSecondaryId: number | null;
  subtitlesVisible: boolean;
  subtitleDelayMs: number;
  mediaType?: string;
  mediaId?: string;
  videoUrl?: string;
  season?: number;
  episode?: number;
  filename?: string;
  videoSizeBytes?: number;
  activeSubtitleText?: string;
  activeSubtitleFormat?: "srt" | "vtt" | "ass";
  autoSyncCues?: readonly AutoSyncCueItem[];
  autoSyncStatus?: string | null;
  initialStyle?: Partial<SubtitleStyle>;
  onSelectPrimary: (id: number | null) => void;
  onSelectSecondary: (id: number | null) => void;
  onToggleVisible: (visible: boolean) => void;
  onDelayDelta: (deltaMs: number) => void;
  onDelayReset: () => void;
  onDispatch: (action: PlayerAction) => void;
  onNotify: (msg: string) => void;
  onRegisterEscapeInterceptor?: (handler: () => boolean) => () => void;
  onClose: () => void;
}

interface UnifiedSubtitleOption {
  id: string;
  kind: "embedded" | "addon";
  trackId?: number;
  onlineIndex?: number;
  onlineId?: string;
  url?: string;
  languageKey: string;
  sourceLabel: string;
  title: string;
  formatBadge: string;
  metadata: string;
  selected: boolean;
}

interface LanguageGroupItem {
  key: string;
  label: string;
  count: number;
}

const PRIMARY_COLOR_SWATCHES: readonly string[] = [
  "#FFFFFFFF",
  "#FFFFEB3B",
  "#FF00E5FF",
  "#FF000000",
];

const EXTRA_COLOR_SWATCHES: readonly string[] = SUBTITLE_COLOR_SWATCHES.filter(
  (swatch) => !PRIMARY_COLOR_SWATCHES.includes(swatch.toUpperCase()),
);

function quoteFontFamily(family: string): string {
  return `"${family.replace(/[\\"]/g, "\\$&")}", sans-serif`;
}

function normalizeLanguageKey(value?: string | null): string {
  const normalized = String(value || "")
    .trim()
    .toLowerCase()
    .replace(/_/g, "-");
  if (!normalized || normalized === "und" || normalized === "unknown") return "__unknown__";
  return normalized;
}

function displayLanguageName(languageKey: string): string {
  if (languageKey === "__off__") return "Off";
  if (languageKey === "__unknown__") return "Unknown";
  try {
    const locale = (typeof document !== "undefined" && document.documentElement.lang) || "en";
    const displayNames = new Intl.DisplayNames([locale], { type: "language" });
    return displayNames.of(languageKey) || languageKey.toUpperCase();
  } catch {
    return languageKey.toUpperCase();
  }
}

function inferFormatBadge(...hints: Array<string | undefined | null>): string {
  const joined = hints.filter(Boolean).join(" ").toLowerCase();
  if (joined.includes("ass") || joined.includes("ssa")) return "ASS";
  if (joined.includes("vtt") || joined.includes("webvtt")) return "VTT";
  if (joined.includes("srt") || joined.includes("subrip")) return "SRT";
  if (joined.includes("pgs") || joined.includes("hdmv")) return "PGS";
  if (joined.includes("dvd") || joined.includes("vobsub")) return "SUB";
  return "";
}

export function SubtitlesModal(props: SubtitlesModalProps) {
  const [style, setStyle] = createSignal<SubtitleStyle>({
    ...DEFAULT_SUBTITLE_STYLE,
    ...(props.initialStyle ?? {}),
  });
  const [fonts, setFonts] = createSignal<SubtitleFont[]>([]);
  const [onlineSubs, setOnlineSubs] = createSignal<OnlineSubtitle[]>([]);
  const [onlineLoading, setOnlineLoading] = createSignal(false);
  const [onlineError, setOnlineError] = createSignal<string | null>(null);
  const [styleError, setStyleError] = createSignal<string | null>(null);
  const [fontError, setFontError] = createSignal<string | null>(null);
  const [externalUrl, setExternalUrl] = createSignal("");
  const [selectedOnlineId, setSelectedOnlineId] = createSignal<string | null>(null);
  const [activeLangKey, setActiveLangKey] = createSignal<string>("__off__");
  const [userPickedLang, setUserPickedLang] = createSignal(false);
  const [fontPickerOpen, setFontPickerOpen] = createSignal(false);
  const [autoSyncSettings, setAutoSyncSettings] = createSignal<AutoSyncSettingsDto | null>(null);
  const [autoSyncResult, setAutoSyncResult] = createSignal<AutoSyncRunResultDto | null>(null);
  const [autoSyncRunning, setAutoSyncRunning] = createSignal(false);
  const [autoSyncError, setAutoSyncError] = createSignal<string | null>(null);
  const [pickedSubText, setPickedSubText] = createSignal<string | null>(null);
  const [pickedSubFormat, setPickedSubFormat] = createSignal<"srt" | "vtt" | "ass">("srt");
  const [pickedSubName, setPickedSubName] = createSignal<string | null>(null);
  const [asrBusy, setAsrBusy] = createSignal(false);
  const [asrProgress, setAsrProgress] = createSignal<PackProgressEvent | null>(null);

  let disposed = false;
  let onlineReqSeq = 0;
  let subFileSeq = 0;
  const pendingSubUrls = new Set<string>();
  const pendingSubTimers = new Set<number>();
  let subFileInputRef: HTMLInputElement | undefined;
  let unlistenPack: (() => void) | undefined;
  let unregisterEscapeInterceptor: (() => void) | undefined;

  const loadStyleAndFonts = async () => {
    try {
      const [loadedStyle, loadedFonts] = await Promise.all([
        playerIpc.subtitlesGetStyle(),
        playerIpc.subtitlesListFonts(),
      ]);
      if (disposed) return;
      if (loadedStyle && !props.initialStyle) setStyle(loadedStyle);
      if (Array.isArray(loadedFonts)) setFonts(loadedFonts);
      setStyleError(null);
    } catch (err) {
      if (!disposed) setStyleError(describePlayerError(err));
    }
  };

  const fetchOnlineSubtitles = async (language?: string) => {
    const id = props.mediaId?.trim();
    if (!id) {
      setOnlineSubs([]);
      return;
    }
    const seq = ++onlineReqSeq;
    setOnlineLoading(true);
    setOnlineError(null);
    try {
      const rows = await playerIpc.subtitlesFetchOnline({
        media_type: props.mediaType || "movie",
        id,
        video_url: props.videoUrl ?? null,
        season: props.season ?? null,
        episode: props.episode ?? null,
        filename: props.filename ?? null,
        video_size_bytes: props.videoSizeBytes ?? null,
        language: language && language !== "__off__" && language !== "__unknown__" ? language : null,
      });
      if (!disposed && seq === onlineReqSeq) {
        setOnlineSubs(Array.isArray(rows) ? rows : []);
      }
    } catch (err) {
      if (!disposed && seq === onlineReqSeq) {
        setOnlineError(describePlayerError(err));
      }
    } finally {
      if (!disposed && seq === onlineReqSeq) {
        setOnlineLoading(false);
      }
    }
  };

  const handleEscapeIntercept = (): boolean => {
    if (fontPickerOpen()) {
      setFontPickerOpen(false);
      return true;
    }
    return false;
  };

  const handleFontPickerEsc = (e: KeyboardEvent) => {
    if (e.key === "Escape" && handleEscapeIntercept()) {
      e.preventDefault();
      e.stopPropagation();
    }
  };

  onMount(() => {
    window.addEventListener("keydown", handleFontPickerEsc, true);
    unregisterEscapeInterceptor = props.onRegisterEscapeInterceptor?.(handleEscapeIntercept);
    // DEV-only preview seeding: stripped completely when Vite replaces import.meta.env.DEV with false.
    if (import.meta.env.DEV && !isTauriRuntime() && typeof window !== "undefined") {
      if (new URLSearchParams(window.location.search).get("qa_player_oracle") === "subtitles") {
        setOnlineSubs([
          {
            id: "addon-1",
            url: "#subtitle-en-hi.srt",
            language: "eng",
            name: "English · HI",
            addon_name: "OpenSubtitles v3",
            is_hearing_impaired: true,
          },
          {
            id: "addon-2",
            url: "#subtitle-en-retail.ass",
            language: "eng",
            name: "English · Retail",
            addon_name: "SubDL",
            is_hearing_impaired: false,
          },
          {
            id: "addon-3",
            url: "#subtitle-es-1.srt",
            language: "spa",
            name: "Spanish",
            addon_name: "OpenSubtitles v3",
            is_hearing_impaired: false,
          },
          {
            id: "addon-4",
            url: "#subtitle-es-2.srt",
            language: "spa",
            name: "Spanish (LA)",
            addon_name: "SubDL",
            is_hearing_impaired: false,
          },
          {
            id: "addon-5",
            url: "#subtitle-fr-1.srt",
            language: "fra",
            name: "French",
            addon_name: "OpenSubtitles v3",
            is_hearing_impaired: false,
          },
          {
            id: "addon-6",
            url: "#subtitle-ar-1.srt",
            language: "ara",
            name: "Arabic",
            addon_name: "SubDL",
            is_hearing_impaired: false,
          },
          {
            id: "addon-7",
            url: "#subtitle-ar-2.srt",
            language: "ara",
            name: "Arabic · Retail",
            addon_name: "OpenSubtitles v3",
            is_hearing_impaired: false,
          },
        ]);
        return;
      }
    }
    void loadStyleAndFonts();
    if (props.mediaId) void fetchOnlineSubtitles();
    void autosyncGetSettings()
      .then((st) => {
        if (!disposed) setAutoSyncSettings(st);
      })
      .catch((err) => {
        if (!disposed) setAutoSyncError(normalizeError(err));
      });
    if (isTauriRuntime()) {
      void onPackProgress((ev) => {
        if (!disposed && ev.pack_id === "sherpa-onnx") {
          setAsrProgress(ev);
          if (ev.phase === "done") {
            void autosyncGetSettings()
              .then((st) => {
                if (!disposed) setAutoSyncSettings(st);
              })
              .catch((err) => {
                if (!disposed) setAutoSyncError(normalizeError(err));
              });
          }
        }
      })
        .then((off) => {
          if (disposed) off();
          else unlistenPack = off;
        })
        .catch((err) => {
          console.debug("onPackProgress failed:", normalizeError(err));
        });
    }
  });

  onCleanup(() => {
    disposed = true;
    onlineReqSeq++;
    subFileSeq++;
    for (const timer of pendingSubTimers) window.clearTimeout(timer);
    pendingSubTimers.clear();
    pendingSubUrls.clear();
    window.removeEventListener("keydown", handleFontPickerEsc, true);
    unregisterEscapeInterceptor?.();
    unlistenPack?.();
  });

  const unifiedOptions = createMemo<UnifiedSubtitleOption[]>(() => {
    const out: UnifiedSubtitleOption[] = [];
    for (const track of props.embeddedTracks) {
      const langKey = normalizeLanguageKey(track.language);
      const formatBadge = inferFormatBadge(track.codec, track.label);
      const metaParts = [
        formatBadge || track.codec?.toUpperCase() || "",
        track.selected ? "Active" : "",
        track.forced ? "Forced" : "",
        track.external ? "External" : "",
      ].filter(Boolean);
      out.push({
        id: `emb:${track.id}`,
        kind: "embedded",
        trackId: track.id,
        languageKey: langKey,
        sourceLabel: track.external ? "External" : "Embedded",
        title: track.label || `Track ${track.id}`,
        formatBadge,
        metadata: metaParts.join(" · ") || `Track ${track.id}`,
        selected: selectedOnlineId() === null && props.activePrimaryId === track.id,
      });
    }
    onlineSubs().forEach((sub, idx) => {
      const langKey = normalizeLanguageKey(sub.language);
      const formatBadge = inferFormatBadge(sub.name, sub.url);
      const metaParts = [
        sub.language.toUpperCase(),
        sub.is_hearing_impaired ? "SDH" : "",
      ].filter(Boolean);
      out.push({
        id: `addon:${sub.id}`,
        kind: "addon",
        onlineIndex: idx,
        onlineId: sub.id,
        url: sub.url,
        languageKey: langKey,
        sourceLabel: sub.addon_name || "Addon",
        title: sub.name || displayLanguageName(langKey),
        formatBadge,
        metadata: metaParts.join(" · "),
        selected: selectedOnlineId() === sub.id,
      });
    });
    return out;
  });

  const languageGroups = createMemo<LanguageGroupItem[]>(() => {
    const counts = new Map<string, number>();
    let selectedLangKey: string | null = null;
    for (const opt of unifiedOptions()) {
      counts.set(opt.languageKey, (counts.get(opt.languageKey) ?? 0) + 1);
      if (opt.selected && selectedLangKey === null) {
        selectedLangKey = opt.languageKey;
      }
    }
    // Pin active track's language first, keep embedded-then-addon insertion order,
    // and push unknown last (matches upstream SubtitleSelectionModel.kt without preferredLanguages).
    const sorted = Array.from(counts.entries())
      .map(([key, count]) => ({
        key,
        label: displayLanguageName(key),
        count,
      }))
      .sort((a, b) => {
        const aRank = a.key === selectedLangKey ? 0 : a.key === "__unknown__" ? 2 : 1;
        const bRank = b.key === selectedLangKey ? 0 : b.key === "__unknown__" ? 2 : 1;
        return aRank - bRank;
      });
    return [{ key: "__off__", label: "Off", count: 0 }, ...sorted];
  });

  // Sync active language rail to selected subtitle until user explicitly navigates
  createEffect(() => {
    const groups = languageGroups();
    const selected = unifiedOptions().find((o) => o.selected);
    if (!userPickedLang()) {
      if (selected) {
        setActiveLangKey(selected.languageKey);
      } else {
        setActiveLangKey("__off__");
      }
      return;
    }
    if (!groups.some((g) => g.key === activeLangKey())) {
      setActiveLangKey(selected ? selected.languageKey : "__off__");
    }
  });

  const visibleOptions = createMemo(() => {
    const key = activeLangKey();
    if (key === "__off__") return [];
    return unifiedOptions().filter((opt) => opt.languageKey === key);
  });

  const inferSubtitleFormat = (fileName: string): "srt" | "vtt" | "ass" | null => {
    const lower = fileName.trim().toLowerCase();
    if (lower.endsWith(".srt")) return "srt";
    if (lower.endsWith(".vtt")) return "vtt";
    if (lower.endsWith(".ass")) return "ass";
    return null;
  };

  const effectiveSubtitleText = () => {
    const picked = pickedSubText();
    if (picked && picked.trim().length > 0) return picked;
    const active = props.activeSubtitleText;
    return active && active.trim().length > 0 ? active : null;
  };

  const effectiveSubtitleFormat = (): "srt" | "vtt" | "ass" =>
    pickedSubText() ? pickedSubFormat() : (props.activeSubtitleFormat ?? "srt");

  const autoSyncBlockReason = () => {
    if (!effectiveSubtitleText()) return "Load an .srt, .vtt, or .ass file to run AutoSync.";
    if (!props.videoUrl) return "Active media URL required for AutoSync.";
    return null;
  };

  const canRunAutoSync = () => autoSyncBlockReason() === null;

  const handleSubtitleFileChange = async (input: HTMLInputElement) => {
    const file = input.files?.[0];
    input.value = "";
    if (!file) return;
    const format = inferSubtitleFormat(file.name);
    if (!format) {
      setAutoSyncError("Unsupported subtitle format. Choose an .srt, .vtt, or .ass file.");
      return;
    }
    const seq = ++subFileSeq;
    setAutoSyncError(null);
    try {
      const text = await file.text();
      if (disposed || seq !== subFileSeq) return;
      if (!text.trim()) {
        setPickedSubText(null);
        setPickedSubName(null);
        setAutoSyncResult(null);
        setAutoSyncError("Selected subtitle file is empty.");
        return;
      }
      setPickedSubText(text);
      setPickedSubFormat(format);
      setPickedSubName(file.name);
      setAutoSyncResult(null);
      props.onNotify(`Loaded ${file.name} for AutoSync`);
    } catch (err) {
      if (!disposed && seq === subFileSeq) {
        setAutoSyncError(normalizeError(err));
      }
    }
  };

  const handleClearPickedSubtitle = () => {
    subFileSeq++;
    setPickedSubText(null);
    setPickedSubName(null);
    setAutoSyncResult(null);
    setAutoSyncError(null);
  };

  const patchAutoSync = async (patch: AutoSyncSettingsPatch) => {
    setAutoSyncError(null);
    setAutoSyncSettings((prev) => (prev ? { ...prev, ...patch } : prev));
    try {
      const saved = await autosyncSetSettings(patch);
      if (!disposed) setAutoSyncSettings(saved);
    } catch (err) {
      if (!disposed) setAutoSyncError(normalizeError(err));
    }
  };

  const handleRunAutoSync = async (useAudioSync: boolean) => {
    const mediaUrl = props.videoUrl;
    const subtitleText = effectiveSubtitleText();
    if (!mediaUrl) {
      setAutoSyncError("Active media URL required for AutoSync.");
      return;
    }
    if (!subtitleText) {
      setAutoSyncError("Load an .srt, .vtt, or .ass file to run AutoSync.");
      return;
    }
    setAutoSyncRunning(true);
    setAutoSyncError(null);
    try {
      const res = await autosyncRun({
        media_url: mediaUrl,
        subtitle_text: subtitleText,
        subtitle_format: effectiveSubtitleFormat(),
        allow_private_network: false,
        use_audio_sync: useAudioSync,
      });
      if (disposed) return;
      setAutoSyncResult(res);
      if (res.status === "applied" && res.offset_ms !== 0) {
        props.onDelayDelta(res.offset_ms);
        props.onNotify(
          `AutoSync applied ${formatSubtitleDelayMs(res.offset_ms)} (${Math.round(res.confidence * 100)}%)`,
        );
      } else {
        props.onNotify(`AutoSync: ${res.status}${res.reason ? ` (${res.reason})` : ""}`);
      }
    } catch (err) {
      if (!disposed) setAutoSyncError(normalizeError(err));
    } finally {
      if (!disposed) setAutoSyncRunning(false);
    }
  };

  const handleCancelAutoSync = async () => {
    try {
      await autosyncCancel();
      if (!disposed) {
        setAutoSyncRunning(false);
        props.onNotify("AutoSync cancelled");
      }
    } catch (err) {
      if (!disposed) setAutoSyncError(normalizeError(err));
    }
  };

  const handleToggleAsrPack = async () => {
    const installed = autoSyncSettings()?.asr_installed;
    setAsrBusy(true);
    setAutoSyncError(null);
    if (!installed) {
      setAsrProgress({ pack_id: "sherpa-onnx", bytes: 0, total_bytes: null, phase: "download" });
    }
    try {
      const saved = installed ? await autosyncRemoveAsr() : await autosyncInstallAsr();
      if (!disposed) {
        setAutoSyncSettings(saved);
        if (installed) setAsrProgress(null);
        props.onNotify(installed ? "ASR pack removed" : "ASR pack installed");
      }
    } catch (err) {
      if (!disposed) setAutoSyncError(normalizeError(err));
    } finally {
      if (!disposed) setAsrBusy(false);
    }
  };

  const totalDelayMs = () => props.subtitleDelayMs;
  const loadedFontUrls = new Set<string>();
  const asrPct = () => {
    const ev = asrProgress();
    if (!ev) return 0;
    if (ev.phase === "done") return 100;
    if (!ev.total_bytes || ev.total_bytes <= 0) return 0;
    return Math.min(100, Math.max(0, (ev.bytes / ev.total_bytes) * 100));
  };

  createEffect(() => {
    const family = style().fontFamily;
    if (!family || typeof FontFace === "undefined") return;
    const match = fonts().find((f) => f.family_name === family);
    if (!match?.url) return;
    const resolvedUrl = resolveSubtitleFontUrl(match.url);
    if (!resolvedUrl || loadedFontUrls.has(resolvedUrl)) return;
    let cancelled = false;
    loadedFontUrls.add(resolvedUrl);
    const safeUrl = resolvedUrl.replace(/["\\\n\r]/g, encodeURIComponent);
    const face = new FontFace(match.family_name, `url("${safeUrl}")`);
    void face
      .load()
      .then((loaded) => {
        if (!disposed && !cancelled) {
          document.fonts.add(loaded);
        }
      })
      .catch((err) => {
        loadedFontUrls.delete(resolvedUrl);
        if (!disposed && !cancelled) setFontError(describePlayerError(err));
      });
    onCleanup(() => {
      cancelled = true;
    });
  });

  const commitStyle = (patch: Partial<SubtitleStyle>) => {
    const next: SubtitleStyle = { ...style(), ...patch };
    setStyle(next);
    setStyleError(null);
    props.onDispatch({ type: "setSubtitleStyle", style: next });
    void playerIpc.subtitlesSetStyle(next).then(
      (saved) => {
        if (!disposed && saved) setStyle(saved);
      },
      (err) => {
        if (!disposed) setStyleError(describePlayerError(err));
      },
    );
  };

  const handleImportFont = async () => {
    setFontError(null);
    try {
      const imported = await playerIpc.subtitlesImportFont();
      if (disposed || !imported) return;
      const updated = await playerIpc.subtitlesListFonts();
      if (!disposed) {
        setFonts(updated);
        commitStyle({ fontFamily: imported.family_name });
        props.onNotify(`Imported font: ${imported.family_name}`);
      }
    } catch (err) {
      if (!disposed) setFontError(describePlayerError(err));
    }
  };

  const handleRemoveFont = async (fileName: string) => {
    setFontError(null);
    try {
      const updated = await playerIpc.subtitlesRemoveFont(fileName);
      if (disposed) return;
      const removed = fonts().find((f) => f.file_name === fileName);
      setFonts(updated);
      if (removed && style().fontFamily === removed.family_name) {
        commitStyle({ fontFamily: null });
      }
    } catch (err) {
      if (!disposed) setFontError(describePlayerError(err));
    }
  };

  const handleAddExternalUrl = () => {
    const trimmed = externalUrl().trim();
    if (!trimmed) return;
    if (!props.subtitlesVisible) props.onToggleVisible(true);
    props.onDispatch({ type: "addExternalSubtitle", path_or_url: trimmed, select: true });
    props.onNotify("Added external subtitle");
    setExternalUrl("");
  };

  const handleSelectOption = (opt: UnifiedSubtitleOption) => {
    if (!props.subtitlesVisible) props.onToggleVisible(true);
    if (opt.kind === "embedded" && opt.trackId !== undefined) {
      setSelectedOnlineId(null);
      props.onSelectPrimary(opt.trackId);
      props.onNotify(`Subtitle: ${opt.title}`);
    } else if (opt.kind === "addon" && opt.onlineId && opt.url) {
      const cappedUrl = opt.url.slice(0, 2048);
      const existing = props.embeddedTracks.find(
        (t) => t.external && t.external_filename === cappedUrl,
      );
      setSelectedOnlineId(opt.onlineId);
      if (existing) {
        props.onSelectPrimary(existing.id);
        props.onNotify(`Subtitle: ${opt.title}`);
        return;
      }
      if (pendingSubUrls.has(cappedUrl)) return;
      pendingSubUrls.add(cappedUrl);
      const timer = window.setTimeout(() => {
        pendingSubUrls.delete(cappedUrl);
        pendingSubTimers.delete(timer);
      }, 8000);
      pendingSubTimers.add(timer);
      props.onDispatch({
        type: "addExternalSubtitle",
        path_or_url: opt.url,
        select: true,
        title: opt.title,
        lang: opt.languageKey !== "__unknown__" ? opt.languageKey : undefined,
      });
      props.onNotify(`Loaded ${displayLanguageName(opt.languageKey)} subtitle`);
    }
  };

  const previewStyle = createMemo(() => {
    const st = style();
    const bgCss = argbToCssColor(st.backgroundColor);
    const hasBg = extractArgbAlphaPct(st.backgroundColor) > 0;
    const outlinePx = Math.max(0, Math.min(4, st.outlineSize * 0.6));
    const outlineCss = argbToCssColor(st.outlineColor);
    const textShadow = hasBg
      ? "none"
      : `${outlinePx}px ${outlinePx}px 0 ${outlineCss}, -${outlinePx}px ${outlinePx}px 0 ${outlineCss}, ${outlinePx}px -${outlinePx}px 0 ${outlineCss}, -${outlinePx}px -${outlinePx}px 0 ${outlineCss}`;
    return {
      color: argbToCssColor(st.textColor),
      background: hasBg ? bgCss : "transparent",
      "font-size": `${Math.max(11, Math.min(22, st.fontSizeSp * 0.8))}px`,
      "font-weight": st.bold ? "700" : "500",
      "font-family": st.fontFamily ? quoteFontFamily(st.fontFamily) : "inherit",
      "text-shadow": textShadow,
      padding: hasBg ? "2px 8px" : "0",
      "border-radius": "4px",
    };
  });

  const textOpacity = () => extractArgbAlphaPct(style().textColor);
  const bgOpacity = () => extractArgbAlphaPct(style().backgroundColor);

  const stepTextOpacity = (delta: number) => {
    const next = Math.max(20, Math.min(100, Math.round((textOpacity() + delta) / 5) * 5));
    commitStyle({ textColor: applyArgbAlpha(style().textColor, next) });
  };

  const stepBgOpacity = (delta: number) => {
    const next = Math.max(0, Math.min(100, Math.round((bgOpacity() + delta) / 5) * 5));
    commitStyle({ backgroundColor: applyArgbAlpha(style().backgroundColor, next) });
  };

  return (
    <div
      class={styles.railBackdrop}
      role="dialog"
      aria-modal="true"
      aria-label="Subtitles"
      onClick={(e) => {
        if (e.target === e.currentTarget) props.onClose();
      }}
    >
      <div class={styles.railPanel}>
        <div class={styles.panelHeader}>
          <h2 class={styles.panelTitle}>Subtitles</h2>
        </div>

        <div class={styles.subtitleRails}>
          {/* Rail 1: Languages (Off + grouped languages with count pills) */}
          <section class={styles.railCol} aria-label="Languages">
            <div class={styles.railTitle}>
              <span>Languages</span>
            </div>
            <div class={styles.scrollList}>
              <For each={languageGroups()}>
                {(item) => {
                  const active = () => activeLangKey() === item.key;
                  return (
                    <button
                      type="button"
                      class={`${styles.listRow} ${styles.subtitleLanguageRow} ${active() ? styles.listRowActive : ""}`}
                      onClick={() => {
                        setUserPickedLang(true);
                        setActiveLangKey(item.key);
                        if (item.key === "__off__") {
                          setSelectedOnlineId(null);
                          props.onSelectPrimary(null);
                        }
                      }}
                    >
                      <span class={styles.listRowPrimary}>{item.label}</span>
                      <Show when={item.count > 0}>
                        <span class={styles.subtitleCountBadge}>{item.count}</span>
                      </Show>
                    </button>
                  );
                }}
              </For>
            </div>
          </section>

          {/* Rail 2: Subtitles (Embedded + Online addon tracks for selected language) */}
          <section class={styles.railCol} aria-label="Subtitles list">
            <div class={styles.railTitle}>
              <span>Subtitles</span>
            </div>
            <div class={styles.scrollList}>
              <Show when={onlineLoading()}>
                <div class={styles.emptyText}>Loading subtitles…</div>
              </Show>
              <Show when={onlineError()}>
                {(msg) => <div class={styles.errorText}>{msg()}</div>}
              </Show>
              <Show when={!onlineLoading() && visibleOptions().length > 0}>
                <For each={visibleOptions()}>
                  {(opt) => {
                    const isSecondary = () =>
                      opt.kind === "embedded" &&
                      opt.trackId !== undefined &&
                      props.activeSecondaryId === opt.trackId;
                    return (
                      <div
                        class={`${styles.listRow} ${styles.subtitleOptionRow} ${opt.selected ? styles.listRowActive : ""}`}
                      >
                        <button
                          type="button"
                          class={styles.subtitleOptionMainBtn}
                          onClick={() => handleSelectOption(opt)}
                        >
                          <span class={styles.subtitleSourceRow}>
                            <span class={styles.subtitleSourceChip}>{opt.sourceLabel}</span>
                          </span>
                          <span class={styles.subtitleOptionTitleRow}>
                            <span class={styles.subtitleOptionTitle}>{opt.title}</span>
                            <Show when={opt.formatBadge}>
                              <span class={styles.subtitleFormatChip}>{opt.formatBadge}</span>
                            </Show>
                          </span>
                          <Show when={opt.metadata}>
                            <span class={styles.subtitleOptionMeta}>{opt.metadata}</span>
                          </Show>
                        </button>
                        <Show when={opt.kind === "embedded" && opt.trackId !== undefined}>
                          <button
                            type="button"
                            class={`${styles.subtitleDualChip} ${isSecondary() ? styles.subtitleDualChipActive : ""}`}
                            title="Toggle secondary dual subtitle"
                            onClick={(e) => {
                              e.stopPropagation();
                              const next = isSecondary() ? null : opt.trackId!;
                              props.onSelectSecondary(next);
                            }}
                          >
                            {isSecondary() ? "2nd ✓" : "2nd"}
                          </button>
                        </Show>
                        <Show when={opt.selected}>
                          <IconCheck size={18} class={styles.subtitleCheckIcon} />
                        </Show>
                      </div>
                    );
                  }}
                </For>
              </Show>
              <Show when={!onlineLoading() && !onlineError() && visibleOptions().length === 0}>
                <div class={styles.emptyText}>
                  {activeLangKey() === "__off__"
                    ? unifiedOptions().length > 0
                      ? "None"
                      : "No subtitles found"
                    : "No subtitles found"}
                </div>
              </Show>
            </div>
          </section>

          {/* Rail 3: Style (Exact upstream vertical order; lower controls scroll naturally below fold) */}
          <section class={styles.railCol} aria-label="Subtitle style">
            <div class={styles.railTitle}>
              <span>Style</span>
            </div>
            <div class={styles.styleScroll}>
              <div class={styles.styleStack}>
                <Show when={styleError()}>
                  {(err) => <div class={styles.errorText}>{err()}</div>}
                </Show>

                {/* 1. Subtitle Delay */}
                <div class={styles.styleSection}>
                  <span class={styles.fieldLabel}>Subtitle Delay</span>
                  <div class={styles.styleControlRow}>
                    <div class={styles.stepper}>
                      <button
                        type="button"
                        class={styles.roundStep}
                        onClick={() => props.onDelayDelta(-100)}
                        aria-label="Delay minus 100ms"
                      >
                        -
                      </button>
                      <span class={styles.stepperValue}>
                        {formatSubtitleDelayMs(props.subtitleDelayMs)}
                      </span>
                      <button
                        type="button"
                        class={styles.roundStep}
                        onClick={() => props.onDelayDelta(100)}
                        aria-label="Delay plus 100ms"
                      >
                        +
                      </button>
                    </div>
                    <button type="button" class={styles.btn} onClick={props.onDelayReset}>
                      Reset
                    </button>
                  </div>
                </div>

                {/* 2. Font */}
                <div class={styles.styleSection}>
                  <span class={styles.fieldLabel}>Font</span>
                  <button
                    type="button"
                    class={styles.fontRow}
                    onClick={() => setFontPickerOpen(true)}
                  >
                    <span>{style().fontFamily || "Default"}</span>
                    <span class={styles.fontRowChevron} aria-hidden="true">
                      ›
                    </span>
                  </button>
                </div>

                {/* 3. Font Size */}
                <div class={styles.styleSection}>
                  <span class={styles.fieldLabel}>Font Size</span>
                  <div class={styles.stepper}>
                    <button
                      type="button"
                      class={styles.roundStep}
                      aria-label="Decrease font size"
                      onClick={() =>
                        commitStyle({ fontSizeSp: Math.max(8, style().fontSizeSp - 2) })
                      }
                    >
                      -
                    </button>
                    <span class={styles.stepperValue}>{style().fontSizeSp}sp</span>
                    <button
                      type="button"
                      class={styles.roundStep}
                      aria-label="Increase font size"
                      onClick={() =>
                        commitStyle({ fontSizeSp: Math.min(40, style().fontSizeSp + 2) })
                      }
                    >
                      +
                    </button>
                  </div>
                </div>

                {/* 4. Bold */}
                <div class={styles.styleSection}>
                  <span class={styles.fieldLabel}>Bold</span>
                  <button
                    type="button"
                    class={`${styles.btn} ${style().bold ? styles.btnActive : ""}`}
                    aria-pressed={style().bold}
                    onClick={() => commitStyle({ bold: !style().bold })}
                  >
                    {style().bold ? "On" : "Off"}
                  </button>
                </div>

                {/* 5. Color */}
                <div class={styles.styleSection}>
                  <span class={styles.fieldLabel}>Color</span>
                  <div class={styles.swatchRow}>
                    <For each={PRIMARY_COLOR_SWATCHES}>
                      {(swatch) => (
                        <button
                          type="button"
                          class={`${styles.swatch} ${
                            style().textColor.slice(3).toUpperCase() ===
                            swatch.slice(3).toUpperCase()
                              ? styles.swatchSelected
                              : ""
                          }`}
                          style={{ background: argbToCssColor(swatch) }}
                          aria-label={`Text color ${swatch}`}
                          onClick={() =>
                            commitStyle({ textColor: applyArgbAlpha(swatch, textOpacity()) })
                          }
                        />
                      )}
                    </For>
                  </div>
                </div>

                {/* 6. Text Opacity */}
                <div class={styles.styleSection}>
                  <span class={styles.fieldLabel}>Text Opacity</span>
                  <div class={styles.stepper}>
                    <button
                      type="button"
                      class={styles.roundStep}
                      aria-label="Decrease text opacity"
                      onClick={() => stepTextOpacity(-10)}
                    >
                      -
                    </button>
                    <span class={styles.stepperValue}>{textOpacity()}%</span>
                    <button
                      type="button"
                      class={styles.roundStep}
                      aria-label="Increase text opacity"
                      onClick={() => stepTextOpacity(10)}
                    >
                      +
                    </button>
                  </div>
                </div>

                {/* Lower upstream controls scrollable cleanly below Text Opacity */}
                <div class={styles.styleSection}>
                  <span class={styles.fieldLabel}>Background Color</span>
                  <div class={styles.swatchRow}>
                    <For each={SUBTITLE_BG_SWATCHES}>
                      {(swatch) => (
                        <button
                          type="button"
                          class={`${styles.swatch} ${
                            style().backgroundColor.toUpperCase() === swatch.toUpperCase()
                              ? styles.swatchSelected
                              : ""
                          }`}
                          style={{
                            background: swatch.startsWith("#00")
                              ? "linear-gradient(135deg, #2b2b2b 45%, #ef5350 45%, #ef5350 55%, #2b2b2b 55%)"
                              : argbToCssColor(swatch),
                          }}
                          aria-label={`Background color ${swatch}`}
                          onClick={() => commitStyle({ backgroundColor: swatch })}
                        />
                      )}
                    </For>
                  </div>
                </div>

                <div class={styles.styleSection}>
                  <span class={styles.fieldLabel}>Background opacity</span>
                  <div class={styles.stepper}>
                    <button
                      type="button"
                      class={styles.roundStep}
                      aria-label="Decrease background opacity"
                      onClick={() => stepBgOpacity(-10)}
                    >
                      -
                    </button>
                    <span class={styles.stepperValue}>{bgOpacity()}%</span>
                    <button
                      type="button"
                      class={styles.roundStep}
                      aria-label="Increase background opacity"
                      onClick={() => stepBgOpacity(10)}
                    >
                      +
                    </button>
                  </div>
                </div>

                <div class={styles.styleSection}>
                  <span class={styles.fieldLabel}>Outline</span>
                  <button
                    type="button"
                    class={`${styles.btn} ${style().outlineSize > 0 ? styles.btnActive : ""}`}
                    onClick={() =>
                      commitStyle({ outlineSize: style().outlineSize > 0 ? 0 : 2 })
                    }
                  >
                    {style().outlineSize > 0 ? "On" : "Off"}
                  </button>
                </div>

                <Show when={style().outlineSize > 0}>
                  <div class={styles.styleSection}>
                    <span class={styles.fieldLabel}>Outline Color</span>
                    <div class={styles.swatchRow}>
                      <For each={SUBTITLE_OUTLINE_SWATCHES}>
                        {(swatch) => (
                          <button
                            type="button"
                            class={`${styles.swatch} ${
                              style().outlineColor.toUpperCase() === swatch.toUpperCase()
                                ? styles.swatchSelected
                                : ""
                            }`}
                            style={{ background: argbToCssColor(swatch) }}
                            aria-label={`Outline color ${swatch}`}
                            onClick={() => commitStyle({ outlineColor: swatch })}
                          />
                        )}
                      </For>
                    </div>
                  </div>
                </Show>

                <div class={styles.styleSection}>
                  <span class={styles.fieldLabel}>Drop shadow</span>
                  <button
                    type="button"
                    class={`${styles.btn} ${style().shadowOffset > 0 ? styles.btnActive : ""}`}
                    onClick={() =>
                      commitStyle({
                        shadowOffset: style().shadowOffset > 0 ? 0 : 2,
                        shadowColor: style().shadowOffset > 0 ? null : "#BF000000",
                      })
                    }
                  >
                    {style().shadowOffset > 0 ? "On" : "Off"}
                  </button>
                </div>

                <Show when={style().shadowOffset > 0}>
                  <div class={styles.styleSection}>
                    <span class={styles.fieldLabel}>Shadow Blur</span>
                    <div class={styles.stepper}>
                      <button
                        type="button"
                        class={styles.roundStep}
                        onClick={() =>
                          commitStyle({ shadowBlur: Math.max(0, style().shadowBlur - 1) })
                        }
                      >
                        -
                      </button>
                      <span class={styles.stepperValue}>{style().shadowBlur}</span>
                      <button
                        type="button"
                        class={styles.roundStep}
                        onClick={() =>
                          commitStyle({ shadowBlur: Math.min(8, style().shadowBlur + 1) })
                        }
                      >
                        +
                      </button>
                    </div>
                  </div>
                </Show>

                <div class={styles.styleSection}>
                  <span class={styles.fieldLabel}>Bottom Offset</span>
                  <div class={styles.stepper}>
                    <button
                      type="button"
                      class={styles.roundStep}
                      onClick={() =>
                        commitStyle({ bottomOffset: Math.max(0, style().bottomOffset - 5) })
                      }
                    >
                      -
                    </button>
                    <span class={styles.stepperValue}>{style().bottomOffset}%</span>
                    <button
                      type="button"
                      class={styles.roundStep}
                      onClick={() =>
                        commitStyle({ bottomOffset: Math.min(80, style().bottomOffset + 5) })
                      }
                    >
                      +
                    </button>
                  </div>
                </div>

                <div class={styles.previewStage}>
                  <span class={styles.previewStageLabel}>Preview</span>
                  <span style={previewStyle()}>Sample subtitle line</span>
                </div>

                <div class={styles.rowBetween}>
                  <span class={styles.fieldLabel}>Visibility</span>
                  <button
                    type="button"
                    class={`${styles.btn} ${props.subtitlesVisible ? styles.btnActive : ""}`}
                    onClick={() => props.onToggleVisible(!props.subtitlesVisible)}
                  >
                    {props.subtitlesVisible ? "Visible" : "Hidden"}
                  </button>
                </div>

                <div class={styles.styleSection}>
                  <span class={styles.fieldLabel}>More Colors</span>
                  <div class={styles.swatchRow}>
                    <For each={EXTRA_COLOR_SWATCHES}>
                      {(swatch) => (
                        <button
                          type="button"
                          class={`${styles.swatch} ${
                            style().textColor.slice(3).toUpperCase() ===
                            swatch.slice(3).toUpperCase()
                              ? styles.swatchSelected
                              : ""
                          }`}
                          style={{ background: argbToCssColor(swatch) }}
                          aria-label={`Text color ${swatch}`}
                          onClick={() =>
                            commitStyle({ textColor: applyArgbAlpha(swatch, textOpacity()) })
                          }
                        />
                      )}
                    </For>
                  </div>
                </div>

                <div class={styles.styleControlRow}>
                  <button
                    type="button"
                    class={`${styles.btn} ${style().useLibass ? styles.btnActive : ""}`}
                    onClick={() => commitStyle({ useLibass: !style().useLibass })}
                  >
                    libass: {style().useLibass ? "On" : "Force"}
                  </button>
                  <button
                    type="button"
                    class={`${styles.btn} ${style().stripSdh ? styles.btnActive : ""}`}
                    onClick={() => commitStyle({ stripSdh: !style().stripSdh })}
                  >
                    Strip SDH
                  </button>
                </div>

                <div class={styles.sectionBox}>
                  <span class={styles.fieldLabel}>External URL / File</span>
                  <div class={styles.rowBetween}>
                    <button
                      type="button"
                      class={styles.btn}
                      onClick={() => void fetchOnlineSubtitles(activeLangKey())}
                      disabled={!props.mediaId || onlineLoading()}
                      title="Refresh online subtitles"
                    >
                      <IconRefresh size={13} />
                      <span>Refresh</span>
                    </button>
                    <button
                      type="button"
                      class={styles.btn}
                      onClick={() => {
                        setSelectedOnlineId(null);
                        props.onDispatch({ type: "clearExternalSubtitles" });
                        props.onNotify("Cleared external subtitles");
                      }}
                    >
                      Clear Ext
                    </button>
                  </div>
                  <div class={styles.rowBetween}>
                    <input
                      class={styles.textInput}
                      type="text"
                      placeholder="https://... or .srt/.vtt/.ass path"
                      value={externalUrl()}
                      onInput={(e) => setExternalUrl(e.currentTarget.value)}
                      onKeyDown={(e) => {
                        if (e.key === "Enter") handleAddExternalUrl();
                      }}
                    />
                    <button
                      type="button"
                      class={styles.btn}
                      aria-label="Add external subtitle"
                      onClick={handleAddExternalUrl}
                    >
                      <IconPlus size={14} />
                    </button>
                  </div>
                  <div class={styles.rowBetween}>
                    <span class={styles.listRowMeta}>
                      {pickedSubName()
                        ? `${pickedSubName()} (${pickedSubFormat().toUpperCase()})`
                        : "Load local subtitle for AutoSync"}
                    </span>
                    <div class={styles.headerActions}>
                      <input
                        ref={subFileInputRef}
                        type="file"
                        accept=".srt,.vtt,.ass"
                        hidden
                        aria-label="Load subtitle file for AutoSync"
                        onChange={(e) => void handleSubtitleFileChange(e.currentTarget)}
                      />
                      <button
                        type="button"
                        class={styles.badge}
                        onClick={() => subFileInputRef?.click()}
                      >
                        {pickedSubName() ? "Replace" : "Load file"}
                      </button>
                      <Show when={pickedSubName()}>
                        <button
                          type="button"
                          class={styles.badge}
                          aria-label="Clear loaded subtitle file"
                          onClick={handleClearPickedSubtitle}
                        >
                          <IconClose size={10} />
                        </button>
                      </Show>
                    </div>
                  </div>
                </div>

                <div class={styles.sectionBox}>
                  <div class={styles.rowBetween}>
                    <span class={styles.fieldLabel}>AutoSync V2</span>
                    <Show when={autoSyncResult() || props.autoSyncStatus}>
                      <span class={styles.badgeAccent}>
                        {autoSyncResult()
                          ? `${autoSyncResult()!.status} · ${Math.round(autoSyncResult()!.confidence * 100)}%`
                          : props.autoSyncStatus}
                      </span>
                    </Show>
                  </div>

                  <div class={styles.rowBetween}>
                    <span class={styles.listRowMeta}>Additive delay</span>
                    <span class={styles.monoValue}>
                      {formatSubtitleDelayMs(totalDelayMs())}
                    </span>
                  </div>

                  <Show when={autoSyncBlockReason()}>
                    {(reason) => <div class={styles.listRowMeta}>{reason()}</div>}
                  </Show>
                  <Show when={autoSyncError()}>
                    {(err) => <div class={styles.errorText}>{err()}</div>}
                  </Show>

                  <Show when={autoSyncSettings()}>
                    {(as) => (
                      <>
                        <div class={styles.rowBetween}>
                          <span class={styles.listRowMeta}>Sampling</span>
                          <div class={styles.chipRow}>
                            <For each={["low", "high"] as AudioSyncSamplingMode[]}>
                              {(mode) => (
                                <button
                                  type="button"
                                  class={`${styles.chip} ${as().audio_sampling_mode === mode ? styles.chipSelected : ""}`}
                                  onClick={() =>
                                    void patchAutoSync({ audio_sampling_mode: mode })
                                  }
                                >
                                  {mode.toUpperCase()}
                                </button>
                              )}
                            </For>
                          </div>
                        </div>
                        <div class={styles.styleControlRow}>
                          <button
                            type="button"
                            class={`${styles.btn} ${as().on_start ? styles.btnActive : ""}`}
                            onClick={() => void patchAutoSync({ on_start: !as().on_start })}
                          >
                            On Start: {as().on_start ? "On" : "Off"}
                          </button>
                          <button
                            type="button"
                            class={`${styles.btn} ${as().aggressive ? styles.btnActive : ""}`}
                            onClick={() =>
                              void patchAutoSync({ aggressive: !as().aggressive })
                            }
                          >
                            Aggressive: {as().aggressive ? "On" : "Off"}
                          </button>
                        </div>
                        <div class={styles.rowBetween}>
                          <span class={styles.listRowMeta}>
                            sherpa-onnx ASR{" "}
                            {as().asr_installed ? `(${as().asr_version ?? "ready"})` : "(opt)"}
                          </span>
                          <button
                            type="button"
                            class={`${styles.btn} ${as().asr_installed ? styles.btnDanger : ""}`}
                            disabled={asrBusy()}
                            onClick={() => void handleToggleAsrPack()}
                          >
                            {asrBusy()
                              ? "Working…"
                              : as().asr_installed
                                ? "Remove"
                                : "Install ASR"}
                          </button>
                        </div>
                        <Show when={asrProgress()}>
                          <div class={styles.asrProgressTrack}>
                            <div
                              class={styles.asrProgressFill}
                              style={{ width: `${asrPct()}%` }}
                            />
                          </div>
                        </Show>
                      </>
                    )}
                  </Show>

                  <div class={styles.styleControlRow}>
                    <Show
                      when={!autoSyncRunning()}
                      fallback={
                        <button
                          type="button"
                          class={`${styles.btn} ${styles.btnDanger}`}
                          onClick={() => void handleCancelAutoSync()}
                        >
                          Cancel Sync
                        </button>
                      }
                    >
                      <button
                        type="button"
                        class={styles.btn}
                        disabled={!canRunAutoSync()}
                        title={autoSyncBlockReason() ?? undefined}
                        onClick={() => void handleRunAutoSync(false)}
                      >
                        Run V2
                      </button>
                      <button
                        type="button"
                        class={styles.btn}
                        disabled={!canRunAutoSync()}
                        title={autoSyncBlockReason() ?? undefined}
                        onClick={() => void handleRunAutoSync(true)}
                      >
                        AudioSync
                      </button>
                    </Show>
                  </div>

                  <div class={styles.styleControlRow}>
                    <button
                      type="button"
                      class={styles.btn}
                      onClick={() => props.onDispatch({ type: "subtitleAutoSyncReload" })}
                    >
                      Reload
                    </button>
                    <button
                      type="button"
                      class={styles.btn}
                      onClick={() => props.onDispatch({ type: "subtitleAutoSyncCapture" })}
                    >
                      Capture
                    </button>
                  </div>

                  <Show when={props.autoSyncCues && props.autoSyncCues.length > 0}>
                    <For each={props.autoSyncCues}>
                      {(cue) => (
                        <button
                          type="button"
                          class={styles.listRow}
                          onClick={() =>
                            props.onDispatch({
                              type: "subtitleAutoSyncCue",
                              index: cue.index,
                            })
                          }
                        >
                          <div class={styles.listRowText}>
                            <span class={styles.listRowPrimary}>{cue.text}</span>
                            <span class={styles.listRowMeta}>{cue.timeLabel}</span>
                          </div>
                        </button>
                      )}
                    </For>
                  </Show>
                </div>

                <button
                  type="button"
                  class={styles.btn}
                  onClick={() => {
                    commitStyle({ ...DEFAULT_SUBTITLE_STYLE });
                    props.onDispatch({ type: "subtitleStyleReset" });
                  }}
                >
                  Reset appearance
                </button>
              </div>
            </div>
          </section>
        </div>
      </div>

      {/* Inline Font Picker Dialog matching upstream #subtitleFontModal */}
      <Show when={fontPickerOpen()}>
        <div
          class={styles.modalBackdrop}
          role="dialog"
          aria-modal="true"
          aria-label="Subtitle font"
          onClick={(e) => {
            e.stopPropagation();
            if (e.target === e.currentTarget) setFontPickerOpen(false);
          }}
        >
          <div class={`${styles.panelCard} ${styles.fontPickerPanel}`}>
            <div class={styles.panelHeader}>
              <h3 class={styles.panelTitle}>Font</h3>
            </div>
            <div class={styles.scrollList}>
              <button
                type="button"
                class={`${styles.listRow} ${!style().fontFamily ? styles.listRowActive : ""}`}
                onClick={() => commitStyle({ fontFamily: null })}
              >
                <span class={styles.fontSampleGlyph}>Aa</span>
                <span class={styles.listRowPrimary}>Default</span>
                <Show when={!style().fontFamily}>
                  <IconCheck size={16} />
                </Show>
              </button>
              <For each={fonts()}>
                {(f) => (
                  <div class={styles.fontOptionRow}>
                    <button
                      type="button"
                      class={`${styles.listRow} ${style().fontFamily === f.family_name ? styles.listRowActive : ""}`}
                      onClick={() => commitStyle({ fontFamily: f.family_name })}
                    >
                      <span
                        class={styles.fontSampleGlyph}
                        style={{ "font-family": quoteFontFamily(f.family_name) }}
                      >
                        Aa
                      </span>
                      <span class={styles.listRowPrimary}>{f.family_name}</span>
                      <Show when={style().fontFamily === f.family_name}>
                        <IconCheck size={16} />
                      </Show>
                    </button>
                    <button
                      type="button"
                      class={styles.railCloseBtn}
                      aria-label={`Remove ${f.family_name}`}
                      onClick={() => void handleRemoveFont(f.file_name)}
                    >
                      <IconTrash size={14} />
                    </button>
                  </div>
                )}
              </For>
            </div>
            <Show when={fontError()}>
              {(err) => <div class={styles.errorText}>{err()}</div>}
            </Show>
            <div class={styles.headerActions}>
              <button type="button" class={styles.btn} onClick={() => void handleImportFont()}>
                Import .ttf/.otf
              </button>
              <button
                type="button"
                class={`${styles.btn} ${styles.btnPrimary}`}
                onClick={() => setFontPickerOpen(false)}
              >
                Done
              </button>
            </div>
          </div>
        </div>
      </Show>
    </div>
  );
}
