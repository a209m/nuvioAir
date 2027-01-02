import { createEffect, createMemo, createSignal, createUniqueId, For, onCleanup, onMount, Show } from "solid-js";
import {
  LoadingArc,
  NuvioDialog,
  primitiveStyles,
  showToast,
  Switch,
} from "./Primitives";
import panelStyles from "./settings/SettingsPanels.module.css";
import {
  IconCheck,
  IconEdit,
  IconEye,
  IconEyeOff,
  IconPlus,
  IconRefresh,
  IconTrash,
} from "../core/icons";
import { isTauriRuntime, normalizeError } from "../core/ipc";
import {
  formatBytes,
  formatTransferRate,
  mediaEnginesIpc,
  type P2pCacheSize,
  type P2pSettingsDto,
  type P2pStatsSnapshot,
  type P2pStatus,
  type P2pTorrentProfile,
  type PackProgressEvent,
  type TuneRecommendation,
  type UsenetIndexerDto,
  type UsenetIndexerSaveInput,
  type UsenetProviderDto,
  type UsenetProviderInput,
  type UsenetSources,
  type UsenetSourcesSaveInput,
  type UsenetStatus,
  type UsenetTestResult,
} from "../core/mediaEnginesIpc";
import styles from "./P2pUsenetPanel.module.css";

const DEFAULT_P2P_SETTINGS: P2pSettingsDto = {
  p2p_enabled: false,
  enable_upload: true,
  hide_torrent_stats: false,
  torrent_profile: "BALANCED",
  cache_size: "GB_2",
  consent: { accepted: false, accepted_at_unix_ms: null, policy_version: 1 },
};

const DEFAULT_USENET_SOURCES: UsenetSources = {
  enabled: false,
  first_use_accepted: false,
  providers: [],
  indexers: [],
  sort: "QUALITY",
  configuration: {
    profile: "balanced",
    readAhead: 0,
    maxConnections: 0,
    prewarmOnLaunch: false,
    fastMkvStartup: true,
    fastNzbFetch: true,
    prefetchResults: false,
    cacheNzb: true,
    allowPrivateNetwork: false,
    holeFilling: false,
    maxMissingArticles: 5,
    maxConsecutiveMissing: 2,
    fallbackEnabled: false,
    fallbackMaxAttempts: 5,
  },
};

const CACHE_SIZE_OPTIONS: readonly { value: P2pCacheSize; label: string; mode: string }[] = [
  { value: "MEMORY_ONLY", label: "Memory Only (RAM)", mode: "Memory" },
  { value: "NONE", label: "Minimal Disk Cache", mode: "Disk" },
  { value: "GB_2", label: "2 GB Disk Cache", mode: "Disk" },
  { value: "GB_5", label: "5 GB Disk Cache", mode: "Disk" },
  { value: "GB_10", label: "10 GB Disk Cache", mode: "Disk" },
];

const PROFILE_OPTIONS: readonly { value: P2pTorrentProfile; label: string }[] = [
  { value: "SOFT", label: "Soft" },
  { value: "BALANCED", label: "Balanced" },
  { value: "FAST", label: "Fast" },
];

function makeId(prefix: string): string {
  const rand = Math.random().toString(36).slice(2, 8);
  return `${prefix}-${Date.now().toString(36)}-${rand}`;
}

function packPercent(ev: PackProgressEvent | null): number {
  if (!ev) return 0;
  if (ev.phase === "done" || ev.phase === "verify" || ev.phase === "extract") return 100;
  if (!ev.total_bytes || ev.total_bytes <= 0) return 0;
  return Math.min(100, Math.max(0, (ev.bytes / ev.total_bytes) * 100));
}

function packPhaseLabel(ev: PackProgressEvent | null): string {
  if (!ev) return "";
  if (ev.phase === "verify") return "Verifying SHA-256 signature…";
  if (ev.phase === "extract") return "Extracting engine…";
  if (ev.phase === "done") return "Verified & installed";
  return `Downloading (${formatBytes(ev.bytes)}${
    ev.total_bytes ? ` / ${formatBytes(ev.total_bytes)}` : ""
  })`;
}

interface ProviderDraft {
  isNew: boolean;
  id: string;
  name: string;
  host: string;
  port: string;
  tls: boolean;
  connections: string;
  priority: string;
  enabled: boolean;
  username: string;
  password: string;
  hasPassword: boolean;
  passwordHint: string | null;
  clearCredentials: boolean;
}

interface IndexerDraft {
  isNew: boolean;
  id: string;
  name: string;
  apiUrl: string;
  apiPath: string;
  priority: string;
  fetchLimit: string;
  enabled: boolean;
  apiKey: string;
  hasApiKey: boolean;
  apiKeyHint: string | null;
  clearApiKey: boolean;
}

function cacheSizeFromStatus(status: P2pStatus): P2pCacheSize {
  const mode = status.cache_mode.toLowerCase();
  if (mode === "memory" || mode === "memory_only") return "MEMORY_ONLY";
  if (status.cache_limit_mb >= 10240) return "GB_10";
  if (status.cache_limit_mb >= 5120) return "GB_5";
  if (status.cache_limit_mb >= 2048) return "GB_2";
  return "NONE";
}

function settingsFromStatus(prev: P2pSettingsDto, status: P2pStatus): P2pSettingsDto {
  return {
    ...prev,
    p2p_enabled: status.enabled,
    enable_upload: status.upload_policy.toLowerCase() !== "disabled",
    cache_size: cacheSizeFromStatus(status),
    consent: {
      ...prev.consent,
      accepted: status.consent_accepted,
    },
  };
}

type DiagnosticModalState =
  | { kind: "test"; providerName: string; report: UsenetTestResult }
  | { kind: "tune"; providerName: string; rec: TuneRecommendation }
  | null;

function providerToSaveInput(p: UsenetProviderDto): UsenetProviderInput {
  return {
    id: p.id,
    name: p.name,
    host: p.host,
    port: p.port,
    tls: p.tls,
    connections: p.connections,
    enabled: p.enabled,
    priority: p.priority,
  };
}

function indexerToSaveInput(i: UsenetIndexerDto): UsenetIndexerSaveInput {
  return {
    id: i.id,
    name: i.name,
    api_url: i.api_url,
    api_path: i.api_path,
    enabled: i.enabled,
    priority: i.priority,
    fetch_results_limit: i.fetch_results_limit,
  };
}

function PillSwitch(props: {
  label: string;
  labelledBy?: string;
  checked: boolean;
  disabled?: boolean;
  onToggle: (next: boolean) => void;
}) {
  return (
    <Switch
      checked={props.checked}
      disabled={props.disabled}
      ariaLabel={props.labelledBy ? undefined : props.label}
      ariaLabelledBy={props.labelledBy}
      onChange={props.onToggle}
    />
  );
}

export type P2pUsenetSection = "all" | "p2p" | "usenet";

export interface P2pUsenetPanelProps {
  section?: P2pUsenetSection;
}

export function P2pUsenetPanel(props: P2pUsenetPanelProps) {
  const uid = createUniqueId();
  const p2pEnabledLabelId = `${uid}-p2p-enabled-label`;
  const p2pCacheSizeId = `${uid}-p2p-cache-size-select`;
  const p2pProfileId = `${uid}-p2p-profile-select`;
  const p2pUploadId = `${uid}-p2p-upload-select`;
  const p2pHideStatsLabelId = `${uid}-p2p-hide-stats-label`;
  const usenetEnabledLabelId = `${uid}-usenet-enabled-label`;

  const activeSection = () => props.section ?? "all";
  const showP2p = () => activeSection() !== "usenet";
  const showUsenet = () => activeSection() !== "p2p";

  const [p2p, setP2p] = createSignal<P2pStatus | null>(null);
  const [p2pSettings, setP2pSettings] = createSignal<P2pSettingsDto>({ ...DEFAULT_P2P_SETTINGS });
  const [p2pStats, setP2pStats] = createSignal<P2pStatsSnapshot | null>(null);
  const [p2pInstalling, setP2pInstalling] = createSignal(false);
  const [p2pPackProgress, setP2pPackProgress] = createSignal<PackProgressEvent | null>(null);
  const [p2pClearing, setP2pClearing] = createSignal(false);
  const [p2pError, setP2pError] = createSignal<string | null>(null);
  const [consentOpen, setConsentOpen] = createSignal(false);
  const [consentChecked, setConsentChecked] = createSignal(false);
  const [consentBusy, setConsentBusy] = createSignal(false);
  const [consentError, setConsentError] = createSignal<string | null>(null);

  const [usenet, setUsenet] = createSignal<UsenetStatus | null>(null);
  const [sources, setSources] = createSignal<UsenetSources>(DEFAULT_USENET_SOURCES);
  const [usenetInstalling, setUsenetInstalling] = createSignal(false);
  const [usenetPackProgress, setUsenetPackProgress] = createSignal<PackProgressEvent | null>(null);
  const [usenetError, setUsenetError] = createSignal<string | null>(null);
  const [savingSources, setSavingSources] = createSignal(false);
  const [testingId, setTestingId] = createSignal<string | null>(null);
  const [tuningId, setTuningId] = createSignal<string | null>(null);
  const [diagModal, setDiagModal] = createSignal<DiagnosticModalState>(null);
  const [diagnostics, setDiagnostics] = createSignal<Record<string, unknown> | null>(null);
  const [usenetStats, setUsenetStats] = createSignal<Record<string, unknown> | null>(null);
  const [clearingUnplayable, setClearingUnplayable] = createSignal(false);

  const [providerDraft, setProviderDraft] = createSignal<ProviderDraft | null>(null);
  const [indexerDraft, setIndexerDraft] = createSignal<IndexerDraft | null>(null);
  const [providerPwVisible, setProviderPwVisible] = createSignal(false);
  const [indexerKeyVisible, setIndexerKeyVisible] = createSignal(false);
  const [modalError, setModalError] = createSignal<string | null>(null);

  let disposed = false;
  let unlistenPack: (() => void) | undefined;
  let unsubP2pStats: (() => void) | undefined;
  let p2pStatsSubscribed = false;
  let p2pStatsSubscribing = false;
  let p2pLoadSeq = 0;
  let usenetLoadSeq = 0;
  let p2pPatchSeq = 0;

  onCleanup(() => {
    disposed = true;
    unlistenPack?.();
    unsubP2pStats?.();
    unsubP2pStats = undefined;
  });

  const applyP2pStatus = (status: P2pStatus) => {
    setP2p(status);
    setP2pSettings((prev) => settingsFromStatus(prev, status));
  };

  const storageModeLabel = createMemo(() =>
    p2pSettings().cache_size === "MEMORY_ONLY" ? "Memory" : "Disk",
  );

  const loadP2pSection = async () => {
    if (!isTauriRuntime()) return;
    const seq = ++p2pLoadSeq;
    try {
      const status = await mediaEnginesIpc.p2pStatus();
      if (!disposed && seq === p2pLoadSeq) applyP2pStatus(status);
    } catch (err) {
      if (!disposed && seq === p2pLoadSeq) setP2pError(normalizeError(err));
    }
    if (!p2pStatsSubscribed && !p2pStatsSubscribing && !disposed && showP2p()) {
      p2pStatsSubscribing = true;
      void mediaEnginesIpc
        .p2pSubscribeStats((snap) => {
          if (!disposed && activeSection() !== "usenet") setP2pStats(snap);
        })
        .then((unsub) => {
          if (disposed) {
            unsub();
          } else {
            unsubP2pStats = unsub;
            p2pStatsSubscribed = true;
          }
        })
        .catch((err) => {
          if (!disposed && activeSection() !== "usenet") setP2pError(normalizeError(err));
        })
        .finally(() => {
          p2pStatsSubscribing = false;
        });
    }
  };

  const loadUsenetSection = async () => {
    if (!isTauriRuntime()) return;
    const seq = ++usenetLoadSeq;
    const [usenetRes, srcRes, diagRes, statsRes] = await Promise.allSettled([
      mediaEnginesIpc.usenetStatus(),
      mediaEnginesIpc.usenetGetSources(),
      mediaEnginesIpc.usenetGetDiagnostics(),
      mediaEnginesIpc.usenetGetStats(),
    ]);
    if (disposed || seq !== usenetLoadSeq) return;
    const errors: string[] = [];
    if (usenetRes.status === "fulfilled") setUsenet(usenetRes.value);
    else errors.push(`Status: ${normalizeError(usenetRes.reason)}`);

    if (srcRes.status === "fulfilled") setSources(srcRes.value);
    else errors.push(`Sources: ${normalizeError(srcRes.reason)}`);

    if (diagRes.status === "fulfilled") setDiagnostics(diagRes.value);
    else errors.push(`Diagnostics: ${normalizeError(diagRes.reason)}`);

    if (statsRes.status === "fulfilled") setUsenetStats(statsRes.value);
    else errors.push(`Stats: ${normalizeError(statsRes.reason)}`);

    setUsenetError(errors.length > 0 ? errors.join(" · ") : null);
  };

  onMount(() => {
    if (!isTauriRuntime()) return;
    void mediaEnginesIpc
      .onPackProgress((ev) => {
        if (disposed) return;
        if (ev.pack_id === "nuvio_engine" && activeSection() !== "usenet") {
          setP2pPackProgress(ev);
        } else if (ev.pack_id === "nuvio-usenet" && activeSection() !== "p2p") {
          setUsenetPackProgress(ev);
        }
      })
      .then((fn) => {
        if (disposed) fn();
        else unlistenPack = fn;
      })
      .catch((err) => {
        if (!disposed && activeSection() !== "usenet") setP2pError(normalizeError(err));
      });
  });

  let prevSection: P2pUsenetSection | null = null;
  createEffect(() => {
    const sec = activeSection();
    if (prevSection !== null && prevSection !== sec) {
      setP2pError(null);
      setUsenetError(null);
      setModalError(null);
      setConsentOpen(false);
      setConsentChecked(false);
      setProviderDraft(null);
      setIndexerDraft(null);
      setProviderPwVisible(false);
      setIndexerKeyVisible(false);
      setDiagModal(null);
    }
    prevSection = sec;
    if (!isTauriRuntime()) return;
    if (sec !== "usenet") void loadP2pSection();
    if (sec !== "p2p") void loadUsenetSection();
  });

  // ---- P2P Handlers ----

  const handleInstallP2p = async () => {
    if (!isTauriRuntime()) {
      setP2pError("Installing nuvio_engine requires the desktop runtime.");
      return;
    }
    setP2pInstalling(true);
    setP2pError(null);
    setP2pPackProgress({ pack_id: "nuvio_engine", phase: "download", bytes: 0, total_bytes: null });
    try {
      const next = await mediaEnginesIpc.p2pInstallEngine();
      if (disposed) return;
      applyP2pStatus(next);
      showToast("nuvio_engine pack installed");
    } catch (err) {
      if (!disposed) setP2pError(normalizeError(err));
    } finally {
      if (!disposed) setP2pInstalling(false);
    }
  };

  const closeConsentDialog = () => {
    if (consentBusy()) return;
    setConsentError(null);
    setConsentOpen(false);
  };

  const applyConsent = async (accepted: boolean) => {
    if (!isTauriRuntime() || consentBusy()) return;
    setConsentBusy(true);
    if (accepted) setConsentError(null);
    else setP2pError(null);
    try {
      let next = await mediaEnginesIpc.p2pSetConsent(accepted);
      if (disposed) return;
      applyP2pStatus(next);
      if (accepted && !next.enabled) {
        const enableSettings: P2pSettingsDto = {
          ...settingsFromStatus(p2pSettings(), next),
          p2p_enabled: true,
          consent: { ...p2pSettings().consent, accepted: true },
        };
        next = await mediaEnginesIpc.p2pSetSettings(enableSettings);
        if (disposed) return;
        applyP2pStatus(next);
      }
      setConsentError(null);
      setConsentOpen(false);
      setConsentChecked(false);
      showToast(next.enabled ? "P2P enabled" : "P2P disabled");
    } catch (err) {
      if (!disposed) {
        const message = normalizeError(err);
        if (accepted) setConsentError(message);
        else setP2pError(message);
      }
    } finally {
      if (!disposed) setConsentBusy(false);
    }
  };

  const updateP2pSettings = async (patch: Partial<P2pSettingsDto>) => {
    const prev = p2pSettings();
    const nextSettings: P2pSettingsDto = { ...prev, ...patch };
    const seq = ++p2pPatchSeq;
    setP2pSettings(nextSettings);
    if (!isTauriRuntime()) return;
    setP2pError(null);
    try {
      const updated = await mediaEnginesIpc.p2pSetSettings(nextSettings);
      if (!disposed && seq === p2pPatchSeq) applyP2pStatus(updated);
    } catch (err) {
      if (!disposed && seq === p2pPatchSeq) {
        setP2pSettings(prev);
        setP2pError(normalizeError(err));
      }
    }
  };

  const handleClearP2pCache = async () => {
    if (!isTauriRuntime()) return;
    setP2pClearing(true);
    setP2pError(null);
    try {
      const res = await mediaEnginesIpc.p2pClearCache();
      if (disposed) return;
      showToast(
        `Reclaimed ${formatBytes(res.reclaimed_bytes)} (${formatBytes(res.remaining_bytes)} remaining)`,
      );
      const status = await mediaEnginesIpc.p2pStatus();
      if (!disposed) applyP2pStatus(status);
    } catch (err) {
      if (!disposed) setP2pError(normalizeError(err));
    } finally {
      if (!disposed) setP2pClearing(false);
    }
  };

  // ---- Usenet Handlers ----

  const handleInstallUsenet = async () => {
    if (!isTauriRuntime()) {
      setUsenetError("Installing nuvio-usenet requires the desktop runtime.");
      return;
    }
    setUsenetInstalling(true);
    setUsenetError(null);
    setUsenetPackProgress({ pack_id: "nuvio-usenet", phase: "download", bytes: 0, total_bytes: null });
    try {
      const next = await mediaEnginesIpc.usenetInstallSidecar();
      if (disposed) return;
      setUsenet(next);
      showToast("nuvio-usenet sidecar pack installed");
    } catch (err) {
      if (!disposed) setUsenetError(normalizeError(err));
    } finally {
      if (!disposed) setUsenetInstalling(false);
    }
  };

  const persistUsenet = async (input: UsenetSourcesSaveInput, okMessage?: string) => {
    if (!isTauriRuntime()) return false;
    setSavingSources(true);
    setUsenetError(null);
    try {
      const updated = await mediaEnginesIpc.usenetSaveSources(input);
      if (disposed) return false;
      setSources(updated);
      if (okMessage) showToast(okMessage);
      return true;
    } catch (err) {
      if (!disposed) setUsenetError(normalizeError(err));
      return false;
    } finally {
      if (!disposed) setSavingSources(false);
    }
  };

  const baseSaveInput = (override?: Partial<UsenetSourcesSaveInput>): UsenetSourcesSaveInput => {
    const cur = sources();
    return {
      enabled: cur.enabled,
      first_use_accepted: cur.first_use_accepted,
      sort: cur.sort,
      configuration: cur.configuration,
      providers: cur.providers.map(providerToSaveInput),
      indexers: cur.indexers.map(indexerToSaveInput),
      ...override,
    };
  };

  const openAddProvider = () => {
    setModalError(null);
    setProviderPwVisible(false);
    setProviderDraft({
      isNew: true,
      id: makeId("nntp"),
      name: "",
      host: "",
      port: "563",
      tls: true,
      connections: "20",
      priority: "1",
      enabled: true,
      username: "",
      password: "",
      hasPassword: false,
      passwordHint: null,
      clearCredentials: false,
    });
  };

  const openEditProvider = (p: UsenetProviderDto) => {
    setModalError(null);
    setProviderPwVisible(false);
    // NEVER prefill plaintext password or username secrets
    setProviderDraft({
      isNew: false,
      id: p.id,
      name: p.name,
      host: p.host,
      port: String(p.port),
      tls: p.tls,
      connections: String(p.connections),
      priority: String(p.priority),
      enabled: p.enabled,
      username: "",
      password: "",
      hasPassword: p.has_password,
      passwordHint: p.password_hint,
      clearCredentials: false,
    });
  };

  const handleSaveProvider = async (e: Event) => {
    e.preventDefault();
    const d = providerDraft();
    if (!d) return;
    const port = Number(d.port);
    const connections = Number(d.connections);
    const priority = Number(d.priority);
    if (!d.name.trim() || !d.host.trim()) {
      setModalError("Provider name and host are required.");
      return;
    }
    if (!Number.isInteger(port) || port < 1 || port > 65535) {
      setModalError("Port must be between 1 and 65535.");
      return;
    }
    if (!Number.isInteger(connections) || connections < 1 || connections > 4096) {
      setModalError("Connections must be between 1 and 4096.");
      return;
    }
    if (!Number.isInteger(priority) || priority < 1 || priority > 5) {
      setModalError("Priority must be between 1 and 5.");
      return;
    }
    setModalError(null);

    const entry: UsenetProviderInput = {
      id: d.id,
      name: d.name.trim(),
      host: d.host.trim(),
      port,
      tls: d.tls,
      connections,
      priority,
      enabled: d.enabled,
      clear_password: d.clearCredentials || undefined,
      username: d.username.trim() ? d.username.trim() : undefined,
      password: d.password.length > 0 ? d.password : undefined,
    };

    const existing = sources().providers.map(providerToSaveInput);
    const providers = d.isNew
      ? [...existing, entry]
      : existing.map((p) => (p.id === d.id ? entry : p));

    const ok = await persistUsenet(baseSaveInput({ providers }), "NNTP provider saved");
    if (ok && !disposed) setProviderDraft(null);
  };

  const handleRemoveProvider = async (provider: UsenetProviderDto) => {
    const providers = sources()
      .providers.filter((p) => p.id !== provider.id)
      .map(providerToSaveInput);
    await persistUsenet(baseSaveInput({ providers }), `Removed ${provider.name}`);
  };

  const handleTestProvider = async (provider: UsenetProviderDto) => {
    setTestingId(provider.id);
    setUsenetError(null);
    try {
      const report = await mediaEnginesIpc.usenetTestNntp(provider.id);
      if (disposed) return;
      setDiagModal({ kind: "test", providerName: provider.name, report });
    } catch (err) {
      if (!disposed) setUsenetError(normalizeError(err));
    } finally {
      if (!disposed) setTestingId(null);
    }
  };

  const handleTuneProvider = async (provider: UsenetProviderDto) => {
    setTuningId(provider.id);
    setUsenetError(null);
    try {
      const rec = await mediaEnginesIpc.usenetTuneNntp(provider.id);
      if (disposed) return;
      setDiagModal({ kind: "tune", providerName: provider.name, rec });
    } catch (err) {
      if (!disposed) setUsenetError(normalizeError(err));
    } finally {
      if (!disposed) setTuningId(null);
    }
  };

  const openAddIndexer = () => {
    setModalError(null);
    setIndexerKeyVisible(false);
    setIndexerDraft({
      isNew: true,
      id: makeId("idx"),
      name: "",
      apiUrl: "",
      apiPath: "/api",
      priority: "1",
      fetchLimit: "",
      enabled: true,
      apiKey: "",
      hasApiKey: false,
      apiKeyHint: null,
      clearApiKey: false,
    });
  };

  const openEditIndexer = (idx: UsenetIndexerDto) => {
    setModalError(null);
    setIndexerKeyVisible(false);
    // NEVER prefill plaintext API key
    setIndexerDraft({
      isNew: false,
      id: idx.id,
      name: idx.name,
      apiUrl: idx.api_url,
      apiPath: idx.api_path || "/api",
      priority: String(idx.priority),
      fetchLimit: idx.fetch_results_limit != null ? String(idx.fetch_results_limit) : "",
      enabled: idx.enabled,
      apiKey: "",
      hasApiKey: idx.has_api_key,
      apiKeyHint: idx.api_key_hint,
      clearApiKey: false,
    });
  };

  const handleSaveIndexer = async (e: Event) => {
    e.preventDefault();
    const d = indexerDraft();
    if (!d) return;
    if (!d.name.trim() || !d.apiUrl.trim()) {
      setModalError("Indexer name and API URL are required.");
      return;
    }
    const priority = Number(d.priority);
    if (!Number.isInteger(priority) || priority < 1 || priority > 5) {
      setModalError("Indexer priority must be between 1 and 5.");
      return;
    }
    const limitRaw = d.fetchLimit.trim();
    const fetchLimit = limitRaw ? Number(limitRaw) : null;
    if (fetchLimit != null && (!Number.isInteger(fetchLimit) || fetchLimit < 0 || fetchLimit > 1000)) {
      setModalError("Fetch results limit must be between 0 and 1000.");
      return;
    }
    setModalError(null);

    const entry: UsenetIndexerSaveInput = {
      id: d.id,
      name: d.name.trim(),
      api_url: d.apiUrl.trim(),
      api_path: d.apiPath.trim(),
      enabled: d.enabled,
      priority,
      fetch_results_limit: fetchLimit,
      clear_api_key: d.clearApiKey || undefined,
      api_key: d.apiKey.trim() ? d.apiKey.trim() : undefined,
    };

    const existing = sources().indexers.map(indexerToSaveInput);
    const indexers = d.isNew
      ? [...existing, entry]
      : existing.map((i) => (i.id === d.id ? entry : i));

    const ok = await persistUsenet(baseSaveInput({ indexers }), "Newznab indexer saved");
    if (ok && !disposed) setIndexerDraft(null);
  };

  const handleRemoveIndexer = async (idx: UsenetIndexerDto) => {
    const indexers = sources()
      .indexers.filter((i) => i.id !== idx.id)
      .map(indexerToSaveInput);
    await persistUsenet(baseSaveInput({ indexers }), `Removed ${idx.name}`);
  };

  const refreshDiagnostics = async () => {
    if (!isTauriRuntime()) return;
    setUsenetError(null);
    try {
      const [diag, stats] = await Promise.all([
        mediaEnginesIpc.usenetGetDiagnostics(),
        mediaEnginesIpc.usenetGetStats(),
      ]);
      if (disposed) return;
      setDiagnostics(diag);
      setUsenetStats(stats);
      showToast("Diagnostics refreshed");
    } catch (err) {
      if (!disposed) setUsenetError(normalizeError(err));
    }
  };

  const handleClearUnplayable = async () => {
    if (!isTauriRuntime()) return;
    setClearingUnplayable(true);
    setUsenetError(null);
    try {
      const cleared = await mediaEnginesIpc.usenetClearUnplayable();
      if (disposed) return;
      showToast(`Cleared ${cleared} unplayable release${cleared === 1 ? "" : "s"}`);
      await refreshDiagnostics();
    } catch (err) {
      if (!disposed) setUsenetError(normalizeError(err));
    } finally {
      if (!disposed) setClearingUnplayable(false);
    }
  };

  return (
    <div class={panelStyles.panelStack} data-focus-group="p2p_usenet_panel">
      {/* ==================== P2P / TORRENT ENGINE ==================== */}
      <Show when={showP2p()}>
        <Show when={p2pError()}>
          {(msg) => (
            <div class={panelStyles.errorBox} role="alert" style={{ display: "flex", "align-items": "center", "justify-content": "space-between", gap: "12px" }}>
              <span>{msg()}</span>
              <button
                type="button"
                class={primitiveStyles.btnSecondary}
                onClick={() => void loadP2pSection()}
              >
                Retry
              </button>
            </div>
          )}
        </Show>

        <div class={panelStyles.sectionBlock}>
          <span class={panelStyles.sectionLabel}>P2P STREAMING</span>
          <section class={panelStyles.cardGrouped}>
            <div class={panelStyles.row}>
              <div class={panelStyles.rowInfo}>
                <span id={p2pEnabledLabelId} class={panelStyles.rowLabel}>
                  Enable P2P streaming
                </span>
                <span class={panelStyles.rowDesc}>
                  {p2p()?.consent_accepted
                    ? "Your IP address is visible to peers while streaming torrents."
                    : "Streaming torrents connects to peer swarms and exposes your public IP address."}
                </span>
              </div>
              <div class={panelStyles.rowControl}>
                <Show
                  when={p2p()?.consent_accepted}
                  fallback={
                    <button
                      type="button"
                      class={primitiveStyles.btnPrimary}
                      data-focus-id="p2p-consent-open"
                      onClick={() => {
                        setConsentError(null);
                        setConsentChecked(false);
                        setConsentOpen(true);
                      }}
                    >
                      Review &amp; Enable
                    </button>
                  }
                >
                  <PillSwitch
                    label="Enable P2P streaming"
                    labelledBy={p2pEnabledLabelId}
                    checked={Boolean(p2p()?.enabled)}
                    disabled={consentBusy()}
                    onToggle={(next) => void updateP2pSettings({ p2p_enabled: next })}
                  />
                </Show>
              </div>
            </div>

            <div class={panelStyles.row}>
              <div class={panelStyles.rowInfo}>
                <span class={panelStyles.rowLabel}>nuvio_engine Native Pack</span>
                <span class={panelStyles.rowDesc}>
                  {p2p()?.installed
                    ? `${p2p()?.engine_version ? `v${p2p()?.engine_version} · ` : ""}SHA-256 verified${p2p()?.running ? " · Running" : ""}`
                    : p2p()?.engine_version
                      ? `v${p2p()?.engine_version} · Optional on-demand download`
                      : "Optional on-demand download"}
                </span>
                <Show when={p2pPackProgress()}>
                  {(prog) => (
                    <div class={styles.packProgressWrap}>
                      <div
                        class={styles.progressTrack}
                        role="progressbar"
                        aria-valuenow={Math.round(packPercent(prog()))}
                        aria-valuemin={0}
                        aria-valuemax={100}
                      >
                        <div
                          class={`${styles.progressFill} ${prog().phase === "done" ? styles.progressFillDone : ""}`}
                          style={{ width: `${packPercent(prog()).toFixed(1)}%` }}
                        />
                      </div>
                      <span class="nuvio-label-xs type-mono" style={{ color: "var(--text-muted)" }}>
                        {packPhaseLabel(prog())}
                      </span>
                    </div>
                  )}
                </Show>
              </div>
              <div class={panelStyles.rowControl}>
                <Show
                  when={!p2p()?.installed}
                  fallback={<span class={styles.rowValueText}>Installed</span>}
                >
                  <button
                    type="button"
                    class={primitiveStyles.btnPrimary}
                    data-focus-id="p2p-install-pack"
                    disabled={p2pInstalling()}
                    onClick={() => void handleInstallP2p()}
                  >
                    <Show when={p2pInstalling()}>
                      <LoadingArc size={15} />
                    </Show>
                    <span>Install Pack</span>
                  </button>
                </Show>
              </div>
            </div>
          </section>
        </div>

        <div class={panelStyles.sectionBlock}>
          <span class={panelStyles.sectionLabel}>BEHAVIOR</span>
          <section class={panelStyles.cardGrouped}>
            <div class={panelStyles.row}>
              <div class={panelStyles.rowInfo}>
                <label class={panelStyles.rowLabel} for={p2pCacheSizeId}>
                  Storage Mode &amp; Cache Cap
                </label>
                <span class={panelStyles.rowDesc}>Currently using {storageModeLabel()} mode.</span>
              </div>
              <div class={panelStyles.rowControl}>
                <select
                  id={p2pCacheSizeId}
                  class={panelStyles.select}
                  value={p2pSettings().cache_size}
                  onChange={(e) =>
                    void updateP2pSettings({ cache_size: e.currentTarget.value as P2pCacheSize })
                  }
                >
                  <For each={CACHE_SIZE_OPTIONS}>
                    {(opt) => (
                      <option value={opt.value}>
                        {opt.label} ({opt.mode})
                      </option>
                    )}
                  </For>
                </select>
              </div>
            </div>

            <div class={panelStyles.row}>
              <div class={panelStyles.rowInfo}>
                <label class={panelStyles.rowLabel} for={p2pProfileId}>
                  Connection Profile
                </label>
                <span class={panelStyles.rowDesc}>Tune peer limits and swarm aggressiveness.</span>
              </div>
              <div class={panelStyles.rowControl}>
                <select
                  id={p2pProfileId}
                  class={panelStyles.select}
                  value={p2pSettings().torrent_profile}
                  onChange={(e) =>
                    void updateP2pSettings({
                      torrent_profile: e.currentTarget.value as P2pTorrentProfile,
                    })
                  }
                >
                  <For each={PROFILE_OPTIONS}>
                    {(opt) => <option value={opt.value}>{opt.label}</option>}
                  </For>
                </select>
              </div>
            </div>

            <div class={panelStyles.row}>
              <div class={panelStyles.rowInfo}>
                <label class={panelStyles.rowLabel} for={p2pUploadId}>
                  Upload Policy
                </label>
                <span class={panelStyles.rowDesc}>Control seeding while streaming or downloading.</span>
              </div>
              <div class={panelStyles.rowControl}>
                <select
                  id={p2pUploadId}
                  class={panelStyles.select}
                  value={p2pSettings().enable_upload ? "unlimited" : "disabled"}
                  onChange={(e) =>
                    void updateP2pSettings({ enable_upload: e.currentTarget.value === "unlimited" })
                  }
                >
                  <option value="unlimited">Unlimited Seeding</option>
                  <option value="disabled">Disabled (Download Only)</option>
                </select>
              </div>
            </div>

            <div class={`${panelStyles.row} ${panelStyles.switchRow}`}>
              <div class={panelStyles.rowInfo}>
                <span id={p2pHideStatsLabelId} class={panelStyles.rowLabel}>
                  Hide torrent stats overlay in player
                </span>
                <span class={panelStyles.rowDesc}>
                  Conceal live speed and peer counts during playback.
                </span>
              </div>
              <div class={panelStyles.rowControl}>
                <PillSwitch
                  label="Hide torrent stats overlay in player"
                  labelledBy={p2pHideStatsLabelId}
                  checked={p2pSettings().hide_torrent_stats}
                  onToggle={(next) => void updateP2pSettings({ hide_torrent_stats: next })}
                />
              </div>
            </div>
          </section>
        </div>

        <div class={panelStyles.sectionBlock}>
          <span class={panelStyles.sectionLabel}>STATUS &amp; CACHE</span>
          <section class={panelStyles.cardGrouped}>
            <div class={panelStyles.row}>
              <div class={styles.statsGrid} style={{ width: "100%" }}>
                <div class={styles.statTile}>
                  <span class="nuvio-label-xs" style={{ color: "var(--text-muted)" }}>
                    Download Speed
                  </span>
                  <span class={styles.statValue}>{formatTransferRate(p2pStats()?.download_bps)}</span>
                </div>
                <div class={styles.statTile}>
                  <span class="nuvio-label-xs" style={{ color: "var(--text-muted)" }}>
                    Upload Speed
                  </span>
                  <span class={styles.statValue}>{formatTransferRate(p2pStats()?.upload_bps)}</span>
                </div>
                <div class={styles.statTile}>
                  <span class="nuvio-label-xs" style={{ color: "var(--text-muted)" }}>
                    Peers / Seeds
                  </span>
                  <span class={styles.statValue}>
                    {p2pStats()?.peers ?? 0} / {p2pStats()?.seeds ?? 0}
                  </span>
                </div>
                <div class={styles.statTile}>
                  <span class="nuvio-label-xs" style={{ color: "var(--text-muted)" }}>
                    Disk Cache Used
                  </span>
                  <span class={styles.statValue}>
                    {formatBytes(p2p()?.disk_cache_used_bytes)}
                  </span>
                </div>
              </div>
            </div>

            <div class={panelStyles.row}>
              <div class={panelStyles.rowInfo}>
                <span class={panelStyles.rowLabel}>Clear P2P Cache</span>
                <span class={panelStyles.rowDesc}>Remove cached torrent data from disk.</span>
              </div>
              <div class={panelStyles.rowControl}>
                <button
                  type="button"
                  class={primitiveStyles.btnSecondary}
                  data-focus-id="p2p-clear-cache"
                  disabled={p2pClearing()}
                  onClick={() => void handleClearP2pCache()}
                >
                  <Show when={p2pClearing()} fallback={<IconTrash size={15} />}>
                    <LoadingArc size={15} />
                  </Show>
                  <span>Clear Cache</span>
                </button>
              </div>
            </div>
          </section>
        </div>
      </Show>

      {/* ==================== USENET / NZB ENGINE ==================== */}
      <Show when={showUsenet()}>
        <Show when={usenetError()}>
          {(msg) => (
            <div class={panelStyles.errorBox} role="alert" style={{ display: "flex", "align-items": "center", "justify-content": "space-between", gap: "12px" }}>
              <span>{msg()}</span>
              <button
                type="button"
                class={primitiveStyles.btnSecondary}
                onClick={() => void loadUsenetSection()}
              >
                Retry
              </button>
            </div>
          )}
        </Show>

        <div class={panelStyles.sectionBlock}>
          <span class={panelStyles.sectionLabel}>USENET</span>
          <section class={panelStyles.cardGrouped}>
            <div class={`${panelStyles.row} ${panelStyles.switchRow}`}>
              <div class={panelStyles.rowInfo}>
                <span id={usenetEnabledLabelId} class={panelStyles.rowLabel}>
                  Enable Usenet
                </span>
                <span class={panelStyles.rowDesc}>
                  Stream NZB releases through the local nuvio-usenet sidecar.
                </span>
              </div>
              <div class={panelStyles.rowControl}>
                <PillSwitch
                  label="Enable Usenet"
                  labelledBy={usenetEnabledLabelId}
                  checked={Boolean(sources().enabled)}
                  onToggle={(next) => void persistUsenet(baseSaveInput({ enabled: next }))}
                />
              </div>
            </div>

            <div class={panelStyles.row}>
              <div class={panelStyles.rowInfo}>
                <span class={panelStyles.rowLabel}>nuvio-usenet Go Sidecar Pack</span>
                <span class={panelStyles.rowDesc}>
                  {usenet()?.version ? `v${usenet()?.version}` : "Optional loopback NZB engine"}
                  {` · ${usenet()?.active_sessions ?? 0} active sessions`}
                  {usenet()?.max_concurrency ? ` · max ${usenet()?.max_concurrency}` : ""}
                  {(usenet()?.cache_bytes ?? 0) > 0 ? ` · cache ${formatBytes(usenet()?.cache_bytes)}` : ""}
                  {usenet()?.installed
                    ? usenet()?.running
                      ? ` · Running :${usenet()?.port ?? ""}`
                      : " · SHA-256 verified"
                    : ""}
                </span>
                <Show when={usenetPackProgress()}>
                  {(prog) => (
                    <div class={styles.packProgressWrap}>
                      <div
                        class={styles.progressTrack}
                        role="progressbar"
                        aria-valuenow={Math.round(packPercent(prog()))}
                        aria-valuemin={0}
                        aria-valuemax={100}
                      >
                        <div
                          class={`${styles.progressFill} ${prog().phase === "done" ? styles.progressFillDone : ""}`}
                          style={{ width: `${packPercent(prog()).toFixed(1)}%` }}
                        />
                      </div>
                      <span class="nuvio-label-xs type-mono" style={{ color: "var(--text-muted)" }}>
                        {packPhaseLabel(prog())}
                      </span>
                    </div>
                  )}
                </Show>
              </div>
              <div class={panelStyles.rowControl}>
                <Show
                  when={!usenet()?.installed}
                  fallback={<span class={styles.rowValueText}>{usenet()?.running ? "Running" : "Installed"}</span>}
                >
                  <button
                    type="button"
                    class={primitiveStyles.btnPrimary}
                    data-focus-id="usenet-install-pack"
                    disabled={usenetInstalling()}
                    onClick={() => void handleInstallUsenet()}
                  >
                    <Show when={usenetInstalling()}>
                      <LoadingArc size={15} />
                    </Show>
                    <span>Install Pack</span>
                  </button>
                </Show>
              </div>
            </div>
          </section>
        </div>

        <div class={panelStyles.sectionBlock}>
          <span class={panelStyles.sectionLabel}>
            NNTP PROVIDERS ({sources().providers.length})
          </span>
          <section class={panelStyles.cardGrouped}>
            <div class={panelStyles.row}>
              <div class={panelStyles.rowInfo}>
                <span class={panelStyles.rowLabel}>Add NNTP Provider</span>
                <span class={panelStyles.rowDesc}>
                  Credentials stay device-local in the OS Vault.
                </span>
              </div>
              <div class={panelStyles.rowControl}>
                <button
                  type="button"
                  class={primitiveStyles.btnSecondary}
                  data-focus-id="usenet-add-provider"
                  onClick={openAddProvider}
                >
                  <IconPlus size={15} />
                  <span>Add Provider</span>
                </button>
              </div>
            </div>

            <For each={sources().providers}>
              {(prov) => (
                <div class={`${panelStyles.row} ${styles.stackedRow}`}>
                  <div class={styles.itemTop}>
                    <div class={panelStyles.rowInfo}>
                      <span class={panelStyles.rowLabel}>{prov.name}</span>
                      <span class={panelStyles.rowDesc}>
                        {prov.host}:{prov.port} · {prov.tls ? "NNTPS (TLS)" : "NNTP"} · {prov.connections} conns · Priority {prov.priority} ·{" "}
                        {prov.has_password ? `Vault (${prov.password_hint ?? "saved"})` : "No password"}
                      </span>
                    </div>
                    <div class={panelStyles.rowControl}>
                      <PillSwitch
                        label={`Enable ${prov.name}`}
                        checked={prov.enabled}
                        disabled={savingSources()}
                        onToggle={(next) => {
                          const providers = sources().providers.map((p) =>
                            p.id === prov.id
                              ? { ...providerToSaveInput(p), enabled: next }
                              : providerToSaveInput(p),
                          );
                          void persistUsenet(baseSaveInput({ providers }));
                        }}
                      />
                    </div>
                  </div>
                  <div class={styles.actionsRow}>
                    <button
                      type="button"
                      class={primitiveStyles.btnSecondary}
                      disabled={testingId() === prov.id}
                      onClick={() => void handleTestProvider(prov)}
                    >
                      <Show when={testingId() === prov.id} fallback={<IconCheck size={14} />}>
                        <LoadingArc size={14} />
                      </Show>
                      <span>Test NNTP</span>
                    </button>
                    <button
                      type="button"
                      class={primitiveStyles.btnSecondary}
                      disabled={tuningId() === prov.id}
                      onClick={() => void handleTuneProvider(prov)}
                    >
                      <Show when={tuningId() === prov.id} fallback={<IconRefresh size={14} />}>
                        <LoadingArc size={14} />
                      </Show>
                      <span>Tune Connections</span>
                    </button>
                    <button
                      type="button"
                      class={primitiveStyles.btnSecondary}
                      onClick={() => openEditProvider(prov)}
                    >
                      <IconEdit size={14} />
                      <span>Edit</span>
                    </button>
                    <button
                      type="button"
                      class={primitiveStyles.btnDanger}
                      disabled={savingSources()}
                      onClick={() => void handleRemoveProvider(prov)}
                    >
                      <IconTrash size={14} />
                      <span>Remove</span>
                    </button>
                  </div>
                </div>
              )}
            </For>
          </section>
        </div>

        <div class={panelStyles.sectionBlock}>
          <span class={panelStyles.sectionLabel}>
            NEWZNAB INDEXERS ({sources().indexers.length})
          </span>
          <section class={panelStyles.cardGrouped}>
            <div class={panelStyles.row}>
              <div class={panelStyles.rowInfo}>
                <span class={panelStyles.rowLabel}>Add Newznab Indexer</span>
                <span class={panelStyles.rowDesc}>
                  API keys are masked and stored in the OS Vault.
                </span>
              </div>
              <div class={panelStyles.rowControl}>
                <button
                  type="button"
                  class={primitiveStyles.btnSecondary}
                  data-focus-id="usenet-add-indexer"
                  onClick={openAddIndexer}
                >
                  <IconPlus size={15} />
                  <span>Add Indexer</span>
                </button>
              </div>
            </div>

            <For each={sources().indexers}>
              {(idx) => (
                <div class={`${panelStyles.row} ${styles.stackedRow}`}>
                  <div class={styles.itemTop}>
                    <div class={panelStyles.rowInfo}>
                      <span class={panelStyles.rowLabel}>{idx.name}</span>
                      <span class={panelStyles.rowDesc}>
                        {idx.api_url}
                        {idx.api_path} · Priority {idx.priority} ·{" "}
                        {idx.has_api_key ? `API Key (${idx.api_key_hint ?? "saved"})` : "No API key"}
                      </span>
                    </div>
                    <div class={panelStyles.rowControl}>
                      <PillSwitch
                        label={`Enable ${idx.name}`}
                        checked={idx.enabled}
                        disabled={savingSources()}
                        onToggle={(next) => {
                          const indexers = sources().indexers.map((item) =>
                            item.id === idx.id
                              ? { ...indexerToSaveInput(item), enabled: next }
                              : indexerToSaveInput(item),
                          );
                          void persistUsenet(baseSaveInput({ indexers }));
                        }}
                      />
                    </div>
                  </div>
                  <div class={styles.actionsRow}>
                    <button
                      type="button"
                      class={primitiveStyles.btnSecondary}
                      onClick={() => openEditIndexer(idx)}
                    >
                      <IconEdit size={14} />
                      <span>Edit</span>
                    </button>
                    <button
                      type="button"
                      class={primitiveStyles.btnDanger}
                      disabled={savingSources()}
                      onClick={() => void handleRemoveIndexer(idx)}
                    >
                      <IconTrash size={14} />
                      <span>Remove</span>
                    </button>
                  </div>
                </div>
              )}
            </For>
          </section>
        </div>

        <div class={panelStyles.sectionBlock}>
          <span class={panelStyles.sectionLabel}>DIAGNOSTICS &amp; CACHE</span>
          <section class={panelStyles.cardGrouped}>
            <div class={panelStyles.row}>
              <div class={panelStyles.rowInfo}>
                <span class={panelStyles.rowLabel}>Sidecar Diagnostics</span>
                <span class={panelStyles.rowDesc}>
                  Refresh startup diagnostics and clear unplayable cached releases.
                </span>
              </div>
              <div class={panelStyles.rowControl}>
                <div class={styles.actionsRow}>
                  <button
                    type="button"
                    class={primitiveStyles.btnSecondary}
                    onClick={() => void refreshDiagnostics()}
                  >
                    <IconRefresh size={14} />
                    <span>Refresh</span>
                  </button>
                  <button
                    type="button"
                    class={primitiveStyles.btnSecondary}
                    data-focus-id="usenet-clear-unplayable"
                    disabled={clearingUnplayable()}
                    onClick={() => void handleClearUnplayable()}
                  >
                    <Show when={clearingUnplayable()} fallback={<IconTrash size={14} />}>
                      <LoadingArc size={14} />
                    </Show>
                    <span>Clear Unplayable</span>
                  </button>
                </div>
              </div>
            </div>

            <Show when={diagnostics() || usenetStats()}>
              <div class={panelStyles.row}>
                <div class={styles.formGrid} style={{ width: "100%" }}>
                  <Show when={diagnostics()}>
                    {(diag) => (
                      <div class={styles.field}>
                        <span class={styles.label}>Startup Diagnostics</span>
                        <pre class={styles.diagPre}>{JSON.stringify(diag(), null, 2)}</pre>
                      </div>
                    )}
                  </Show>
                  <Show when={usenetStats()}>
                    {(st) => (
                      <div class={styles.field}>
                        <span class={styles.label}>Source Stats</span>
                        <pre class={styles.diagPre}>{JSON.stringify(st(), null, 2)}</pre>
                      </div>
                    )}
                  </Show>
                </div>
              </div>
            </Show>
          </section>
        </div>
      </Show>

      {/* P2P Consent Modal */}
      <NuvioDialog
        open={consentOpen()}
        title="Enable P2P / Torrent Streaming?"
        onClose={closeConsentDialog}
        actions={
          <>
            <button
              type="button"
              class={primitiveStyles.btnSecondary}
              disabled={consentBusy()}
              onClick={closeConsentDialog}
            >
              Cancel
            </button>
            <button
              type="button"
              class={primitiveStyles.btnPrimary}
              data-focus-id="p2p-consent-confirm"
              disabled={!consentChecked() || consentBusy()}
              onClick={() => void applyConsent(true)}
            >
              {consentBusy() ? "Enabling…" : "Accept & Enable P2P"}
            </button>
          </>
        }
      >
        <Show when={consentError()}>
          {(msg) => (
            <div class={styles.errorBox} role="alert">
              {msg()}
            </div>
          )}
        </Show>
        <p class="nuvio-body-md" style={{ margin: 0, color: "var(--text-secondary)" }}>
          Peer-to-peer streaming shares parts of the file with other peers in the BitTorrent swarm.
          Your public IP address will be visible to those peers unless routed through a VPN.
        </p>
        <label class={styles.consentCheck}>
          <input
            type="checkbox"
            class={styles.checkbox}
            checked={consentChecked()}
            onChange={(e) => setConsentChecked(e.currentTarget.checked)}
          />
          <span>I understand my IP address is visible to P2P swarm peers and consent to enabling nuvio_engine.</span>
        </label>
      </NuvioDialog>

      {/* NNTP Provider Modal */}
      <NuvioDialog
        open={providerDraft() != null}
        title={providerDraft()?.isNew ? "Add NNTP Provider" : "Edit NNTP Provider"}
        onClose={() => {
          setModalError(null);
          setProviderDraft(null);
        }}
      >
        <Show when={providerDraft()}>
          {(d) => (
            <form class={styles.modalForm} onSubmit={(e) => void handleSaveProvider(e)}>
              <Show when={modalError()}>
                {(msg) => <div class={styles.errorBox} role="alert">{msg()}</div>}
              </Show>
              <div class={styles.formGrid}>
                <label class={styles.field}>
                  <span class={styles.label}>Name</span>
                  <input
                    type="text"
                    class={styles.input}
                    placeholder="Primary Provider"
                    value={d().name}
                    onInput={(e) =>
                      setProviderDraft((prev) =>
                        prev ? { ...prev, name: e.currentTarget.value } : prev,
                      )
                    }
                  />
                </label>
                <label class={styles.field}>
                  <span class={styles.label}>Host</span>
                  <input
                    type="text"
                    class={styles.input}
                    placeholder="news.example.com"
                    value={d().host}
                    onInput={(e) =>
                      setProviderDraft((prev) =>
                        prev ? { ...prev, host: e.currentTarget.value } : prev,
                      )
                    }
                  />
                </label>
                <label class={styles.field}>
                  <span class={styles.label}>Port</span>
                  <input
                    type="number"
                    min={1}
                    max={65535}
                    class={styles.input}
                    value={d().port}
                    onInput={(e) =>
                      setProviderDraft((prev) =>
                        prev ? { ...prev, port: e.currentTarget.value } : prev,
                      )
                    }
                  />
                </label>
                <label class={styles.field}>
                  <span class={styles.label}>Connections</span>
                  <input
                    type="number"
                    min={1}
                    max={4096}
                    class={styles.input}
                    value={d().connections}
                    onInput={(e) =>
                      setProviderDraft((prev) =>
                        prev ? { ...prev, connections: e.currentTarget.value } : prev,
                      )
                    }
                  />
                </label>
                <label class={styles.field}>
                  <span class={styles.label}>Priority (1–5)</span>
                  <input
                    type="number"
                    min={1}
                    max={5}
                    class={styles.input}
                    value={d().priority}
                    onInput={(e) =>
                      setProviderDraft((prev) =>
                        prev ? { ...prev, priority: e.currentTarget.value } : prev,
                      )
                    }
                  />
                </label>
                <label class={styles.field}>
                  <span class={styles.label}>Username</span>
                  <input
                    type="text"
                    autocomplete="off"
                    class={styles.input}
                    placeholder={d().isNew ? "NNTP username" : "Leave blank to keep saved"}
                    value={d().username}
                    onInput={(e) =>
                      setProviderDraft((prev) =>
                        prev ? { ...prev, username: e.currentTarget.value } : prev,
                      )
                    }
                  />
                </label>
                <label class={`${styles.field} ${styles.fieldWide}`}>
                  <span class={styles.label}>Password (Vault-backed, never shown)</span>
                  <div class={styles.secretWrap}>
                    <input
                      type={providerPwVisible() ? "text" : "password"}
                      autocomplete="off"
                      spellcheck={false}
                      class={`${styles.input} ${styles.secretInput}`}
                      placeholder={
                        d().hasPassword && !d().clearCredentials
                          ? `Saved (${d().passwordHint ?? "hidden"}) — enter to replace`
                          : "Enter NNTP password"
                      }
                      value={d().password}
                      onInput={(e) =>
                        setProviderDraft((prev) =>
                          prev
                            ? { ...prev, password: e.currentTarget.value, clearCredentials: false }
                            : prev,
                        )
                      }
                    />
                    <button
                      type="button"
                      class={styles.secretEyeBtn}
                      aria-label={providerPwVisible() ? "Hide password" : "Show password"}
                      aria-pressed={providerPwVisible()}
                      onClick={() => setProviderPwVisible((v) => !v)}
                    >
                      <Show when={providerPwVisible()} fallback={<IconEye size={16} />}>
                        <IconEyeOff size={16} />
                      </Show>
                    </button>
                  </div>
                </label>
              </div>

              <div class={styles.toggleRow}>
                <span class={styles.toggleLabelWrap}>Use TLS (NNTPS)</span>
                <PillSwitch
                  label="Use TLS (NNTPS)"
                  checked={d().tls}
                  onToggle={(next) =>
                    setProviderDraft((prev) => (prev ? { ...prev, tls: next } : prev))
                  }
                />
              </div>

              <Show when={!d().isNew && d().hasPassword && !d().clearCredentials}>
                <button
                  type="button"
                  class={primitiveStyles.btnSecondary}
                  style={{ width: "fit-content" }}
                  onClick={() =>
                    setProviderDraft((prev) =>
                      prev ? { ...prev, clearCredentials: true, password: "", username: "" } : prev,
                    )
                  }
                >
                  Clear saved credentials
                </button>
              </Show>

              <div class={styles.actionsRow} style={{ "justify-content": "flex-end" }}>
                <button
                  type="button"
                  class={primitiveStyles.btnSecondary}
                  onClick={() => setProviderDraft(null)}
                >
                  Cancel
                </button>
                <button type="submit" class={primitiveStyles.btnPrimary} disabled={savingSources()}>
                  {savingSources() ? "Saving…" : "Save Provider"}
                </button>
              </div>
            </form>
          )}
        </Show>
      </NuvioDialog>

      {/* Newznab Indexer Modal */}
      <NuvioDialog
        open={indexerDraft() != null}
        title={indexerDraft()?.isNew ? "Add Newznab Indexer" : "Edit Newznab Indexer"}
        onClose={() => {
          setModalError(null);
          setIndexerDraft(null);
        }}
      >
        <Show when={indexerDraft()}>
          {(d) => (
            <form class={styles.modalForm} onSubmit={(e) => void handleSaveIndexer(e)}>
              <Show when={modalError()}>
                {(msg) => <div class={styles.errorBox} role="alert">{msg()}</div>}
              </Show>
              <div class={styles.formGrid}>
                <label class={styles.field}>
                  <span class={styles.label}>Name</span>
                  <input
                    type="text"
                    class={styles.input}
                    placeholder="My Indexer"
                    value={d().name}
                    onInput={(e) =>
                      setIndexerDraft((prev) =>
                        prev ? { ...prev, name: e.currentTarget.value } : prev,
                      )
                    }
                  />
                </label>
                <label class={styles.field}>
                  <span class={styles.label}>Priority (1–5)</span>
                  <input
                    type="number"
                    min={1}
                    max={5}
                    class={styles.input}
                    value={d().priority}
                    onInput={(e) =>
                      setIndexerDraft((prev) =>
                        prev ? { ...prev, priority: e.currentTarget.value } : prev,
                      )
                    }
                  />
                </label>
                <label class={`${styles.field} ${styles.fieldWide}`}>
                  <span class={styles.label}>API URL</span>
                  <input
                    type="url"
                    class={styles.input}
                    placeholder="https://indexer.example.com"
                    value={d().apiUrl}
                    onInput={(e) =>
                      setIndexerDraft((prev) =>
                        prev ? { ...prev, apiUrl: e.currentTarget.value } : prev,
                      )
                    }
                  />
                </label>
                <label class={styles.field}>
                  <span class={styles.label}>API Path</span>
                  <input
                    type="text"
                    class={styles.input}
                    placeholder="/api"
                    value={d().apiPath}
                    onInput={(e) =>
                      setIndexerDraft((prev) =>
                        prev ? { ...prev, apiPath: e.currentTarget.value } : prev,
                      )
                    }
                  />
                </label>
                <label class={styles.field}>
                  <span class={styles.label}>Fetch Limit (optional)</span>
                  <input
                    type="number"
                    min={0}
                    max={1000}
                    class={styles.input}
                    placeholder="Default (200)"
                    value={d().fetchLimit}
                    onInput={(e) =>
                      setIndexerDraft((prev) =>
                        prev ? { ...prev, fetchLimit: e.currentTarget.value } : prev,
                      )
                    }
                  />
                </label>
                <label class={`${styles.field} ${styles.fieldWide}`}>
                  <span class={styles.label}>API Key (Vault-backed, never shown)</span>
                  <div class={styles.secretWrap}>
                    <input
                      type={indexerKeyVisible() ? "text" : "password"}
                      autocomplete="off"
                      spellcheck={false}
                      class={`${styles.input} ${styles.secretInput}`}
                      placeholder={
                        d().hasApiKey && !d().clearApiKey
                          ? `Saved (${d().apiKeyHint ?? "hidden"}) — enter to replace`
                          : "Enter Newznab API key"
                      }
                      value={d().apiKey}
                      onInput={(e) =>
                        setIndexerDraft((prev) =>
                          prev
                            ? { ...prev, apiKey: e.currentTarget.value, clearApiKey: false }
                            : prev,
                        )
                      }
                    />
                    <button
                      type="button"
                      class={styles.secretEyeBtn}
                      aria-label={indexerKeyVisible() ? "Hide API key" : "Show API key"}
                      aria-pressed={indexerKeyVisible()}
                      onClick={() => setIndexerKeyVisible((v) => !v)}
                    >
                      <Show when={indexerKeyVisible()} fallback={<IconEye size={16} />}>
                        <IconEyeOff size={16} />
                      </Show>
                    </button>
                  </div>
                </label>
              </div>

              <Show when={!d().isNew && d().hasApiKey && !d().clearApiKey}>
                <button
                  type="button"
                  class={primitiveStyles.btnSecondary}
                  style={{ width: "fit-content" }}
                  onClick={() =>
                    setIndexerDraft((prev) =>
                      prev ? { ...prev, clearApiKey: true, apiKey: "" } : prev,
                    )
                  }
                >
                  Clear saved API key
                </button>
              </Show>

              <div class={styles.actionsRow} style={{ "justify-content": "flex-end" }}>
                <button
                  type="button"
                  class={primitiveStyles.btnSecondary}
                  onClick={() => setIndexerDraft(null)}
                >
                  Cancel
                </button>
                <button type="submit" class={primitiveStyles.btnPrimary} disabled={savingSources()}>
                  {savingSources() ? "Saving…" : "Save Indexer"}
                </button>
              </div>
            </form>
          )}
        </Show>
      </NuvioDialog>

      {/* NNTP Test / Tune Report Modal */}
      <NuvioDialog
        open={diagModal() != null}
        title={
          diagModal()?.kind === "tune"
            ? `Tune Report — ${diagModal()?.providerName ?? ""}`
            : `NNTP Test — ${diagModal()?.providerName ?? ""}`
        }
        onClose={() => setDiagModal(null)}
        actions={
          <button
            type="button"
            class={primitiveStyles.btnPrimary}
            onClick={() => setDiagModal(null)}
          >
            Close
          </button>
        }
      >
        <Show when={diagModal()}>
          {(modal) => {
            const current = modal();
            if (current.kind === "test") {
              const r = current.report;
              const ok = r.result === "success";
              return (
                <div class={styles.statsGrid}>
                  <div class={styles.statTile}>
                    <span class="nuvio-label-xs" style={{ color: "var(--text-muted)" }}>
                      Result
                    </span>
                    <span
                      class={`${styles.statValue}`}
                      style={{ color: ok ? "var(--color-success)" : "var(--color-danger)" }}
                    >
                      {r.result}
                    </span>
                  </div>
                  <div class={styles.statTile}>
                    <span class="nuvio-label-xs" style={{ color: "var(--text-muted)" }}>
                      Connect
                    </span>
                    <span class={styles.statValue}>{r.connect_ms} ms</span>
                  </div>
                  <div class={styles.statTile}>
                    <span class="nuvio-label-xs" style={{ color: "var(--text-muted)" }}>
                      Auth
                    </span>
                    <span class={styles.statValue}>{r.auth_ms} ms</span>
                  </div>
                  <div class={styles.statTile}>
                    <span class="nuvio-label-xs" style={{ color: "var(--text-muted)" }}>
                      Total
                    </span>
                    <span class={styles.statValue}>{r.total_ms} ms</span>
                  </div>
                  <div class={styles.statTile}>
                    <span class="nuvio-label-xs" style={{ color: "var(--text-muted)" }}>
                      STARTTLS
                    </span>
                    <span class={styles.statValue}>{r.used_starttls ? "Yes" : "No"}</span>
                  </div>
                </div>
              );
            }
            const rec = current.rec;
            return (
              <div class={styles.statsGrid}>
                <div class={styles.statTile}>
                  <span class="nuvio-label-xs" style={{ color: "var(--text-muted)" }}>
                    Recommended Connections
                  </span>
                  <span class={styles.statValue}>{rec.connections}</span>
                </div>
                <div class={styles.statTile}>
                  <span class="nuvio-label-xs" style={{ color: "var(--text-muted)" }}>
                    Memory Profile
                  </span>
                  <span class={styles.statValue}>{rec.buffer_profile}</span>
                </div>
              </div>
            );
          }}
        </Show>
      </NuvioDialog>
    </div>
  );
}
