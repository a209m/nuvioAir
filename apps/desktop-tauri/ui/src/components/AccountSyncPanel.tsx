import { createEffect, createMemo, createSignal, For, onCleanup, onMount, Show } from "solid-js";
import {
  IconBrandMdbList,
  IconCheck,
  IconCloud,
  IconCopy,
  IconExternalLink,
  IconEye,
  IconEyeOff,
  IconLogOut,
  IconRefresh,
  IconServer,
  IconTrash,
  IconUser,
} from "../core/icons";
import { ipc, isTauriRuntime, normalizeError } from "../core/ipc";
import {
  authDisplayLabel,
  clampMdbListPollIntervalSeconds,
  extractPolicyBool,
  formatSyncTimestamp,
  MDBLIST_PROVIDERS,
  networkConditionLabel,
  safeSvgDataUri,
  serverHostLabel,
  TMDB_LANGUAGES,
} from "../core/phase2Helpers";
import { router } from "../core/router";
import type {
  AuthStateDto,
  MdbListDeviceAuthDto,
  MdbListSettingsDto,
  MdbListSettingsPatch,
  NetworkConditionDto,
  ServerStatusDto,
  SyncStatusDto,
  TmdbSettingsDto,
  TmdbSettingsPatch,
} from "../core/types";
import { LoadingArc, NuvioDialog, primitiveStyles, showToast, Switch } from "./Primitives";
import styles from "./AccountSyncPanel.module.css";

export interface AccountSyncPanelProps {
  auth: AuthStateDto;
  server: ServerStatusDto;
  networkCondition: NetworkConditionDto;
  syncStatus: SyncStatusDto | null;
  policy: Record<string, unknown>;
  activeProfileIndex: number;
  onAuthChange: (next: AuthStateDto) => void;
  onSyncStatusChange: (next: SyncStatusDto) => void;
  onRefreshNetwork: () => Promise<void>;
}

const DEFAULT_TMDB: TmdbSettingsDto = {
  enabled: false,
  language: "en",
  has_custom_api_key: false,
  custom_api_key_hint: null,
  use_trailers: true,
  use_artwork: true,
  use_basic_info: true,
  use_details: true,
  use_credits: true,
  use_productions: true,
  use_networks: true,
  use_episodes: true,
  use_season_posters: true,
  use_more_like_this: true,
  use_collections: true,
};

const DEFAULT_MDBLIST: MdbListSettingsDto = {
  enabled: false,
  has_api_key: false,
  api_key_hint: null,
  oauth_connected: false,
  oauth_username: null,
  show_on_hero: false,
  rating_order: MDBLIST_PROVIDERS.map((p) => p.id),
  enabled_providers: MDBLIST_PROVIDERS.map((p) => p.id),
  watched_threshold_percent: 80,
};

const TMDB_MODULES: readonly {
  key: keyof Pick<
    TmdbSettingsDto,
    | "use_trailers"
    | "use_artwork"
    | "use_basic_info"
    | "use_details"
    | "use_credits"
    | "use_productions"
    | "use_networks"
    | "use_episodes"
    | "use_season_posters"
    | "use_more_like_this"
    | "use_collections"
  >;
  label: string;
}[] = [
  { key: "use_trailers", label: "Trailers" },
  { key: "use_artwork", label: "Artwork" },
  { key: "use_basic_info", label: "Basic Info" },
  { key: "use_details", label: "Details" },
  { key: "use_credits", label: "Credits" },
  { key: "use_productions", label: "Productions" },
  { key: "use_networks", label: "Networks" },
  { key: "use_episodes", label: "Episodes" },
  { key: "use_season_posters", label: "Season Posters" },
  { key: "use_more_like_this", label: "More Like This" },
  { key: "use_collections", label: "Collections" },
];

function PillSwitch(props: {
  label: string;
  checked: boolean;
  disabled?: boolean;
  focusId?: string;
  onToggle: (next: boolean) => void;
}) {
  return (
    <Switch
      checked={props.checked}
      disabled={props.disabled}
      ariaLabel={props.label}
      focusId={props.focusId}
      onChange={props.onToggle}
    />
  );
}

export function AccountSyncPanel(props: AccountSyncPanelProps) {
  const [tmdb, setTmdb] = createSignal<TmdbSettingsDto>(DEFAULT_TMDB);
  const [mdblist, setMdbList] = createSignal<MdbListSettingsDto>(DEFAULT_MDBLIST);
  const [tmdbKeyDraft, setTmdbKeyDraft] = createSignal("");
  const [tmdbKeyVisible, setTmdbKeyVisible] = createSignal(false);
  const [mdbKeyDraft, setMdbKeyDraft] = createSignal("");
  const [mdbKeyVisible, setMdbKeyVisible] = createSignal(false);
  const [syncBusy, setSyncBusy] = createSignal(false);
  const [authBusy, setAuthBusy] = createSignal(false);
  const [deleteOpen, setDeleteOpen] = createSignal(false);
  const [panelError, setPanelError] = createSignal<string | null>(null);

  // MDBList OAuth device flow
  const [oauthSession, setOauthSession] = createSignal<MdbListDeviceAuthDto | null>(null);
  const [oauthStatus, setOauthStatus] = createSignal<string | null>(null);
  let oauthTimer: number | undefined;
  let disposed = false;
  let metadataLoadSeq = 0;

  const accountDeletionEnabled = createMemo(() =>
    extractPolicyBool(props.policy, "account_deletion_enabled", false),
  );
  const networkText = createMemo(
    () => networkConditionLabel(props.networkCondition) ?? "Online",
  );
  const isSignedInAccount = createMemo(
    () => props.auth.status === "authenticated" && !props.auth.is_anonymous,
  );
  const oauthQrUri = createMemo(() => safeSvgDataUri(oauthSession()?.qr_svg));

  const stopOauthPoll = () => {
    if (oauthTimer !== undefined) {
      window.clearTimeout(oauthTimer);
      oauthTimer = undefined;
    }
  };

  onMount(() => {
    if (!isTauriRuntime()) return;
    void ipc
      .syncGetStatus()
      .then((status) => {
        if (!disposed) props.onSyncStatusChange(status);
      })
      .catch(() => {
        // Ignore transient status fetch failure.
      });
  });

  // Reload profile-scoped TMDB/MDBList settings across auth, profile, and sync transitions.
  createEffect(() => {
    const _authKey =
      props.auth.status === "authenticated"
        ? `auth:${props.auth.user_id}:${props.auth.is_anonymous}`
        : props.auth.status;
    const _profileIdx = props.activeProfileIndex;
    const _lastSynced = props.syncStatus?.last_synced_ms ?? 0;
    void _authKey;
    void _profileIdx;
    void _lastSynced;
    if (!isTauriRuntime()) return;
    const seq = ++metadataLoadSeq;
    void Promise.allSettled([
      ipc.metadataGetTmdbSettings(),
      ipc.metadataGetMdbListSettings(),
    ]).then(([tmdbRes, mdbRes]) => {
      if (disposed || seq !== metadataLoadSeq) return;
      if (tmdbRes.status === "fulfilled") setTmdb(tmdbRes.value);
      if (mdbRes.status === "fulfilled") setMdbList(mdbRes.value);
    });
  });

  onCleanup(() => {
    disposed = true;
    stopOauthPoll();
  });

  const handleSignOut = async () => {
    if (!isTauriRuntime()) {
      props.onAuthChange({ status: "unauthenticated", signed_out_notice: false, error: null });
      return;
    }
    setAuthBusy(true);
    setPanelError(null);
    try {
      const next = await ipc.authSignOut();
      if (disposed) return;
      props.onAuthChange(next);
      showToast("Signed out");
    } catch (err) {
      if (!disposed) setPanelError(normalizeError(err));
    } finally {
      if (!disposed) setAuthBusy(false);
    }
  };

  const handleDeleteAccount = async () => {
    setDeleteOpen(false);
    if (!accountDeletionEnabled()) return;
    setAuthBusy(true);
    setPanelError(null);
    try {
      const next = await ipc.authDeleteAccount();
      if (disposed) return;
      props.onAuthChange(next);
      showToast("Account deleted");
    } catch (err) {
      if (!disposed) setPanelError(normalizeError(err));
    } finally {
      if (!disposed) setAuthBusy(false);
    }
  };

  const triggerSync = async (scope: "full" | "activity") => {
    if (!isTauriRuntime()) {
      showToast(`Simulated ${scope} sync (non-Tauri preview)`);
      return;
    }
    setSyncBusy(true);
    setPanelError(null);
    try {
      const st = await ipc.syncPullNow(scope);
      if (disposed) return;
      props.onSyncStatusChange(st);
      showToast(st.last_ok ? `Synced (${scope})` : st.error ?? "Sync finished with errors");
    } catch (err) {
      if (!disposed) setPanelError(normalizeError(err));
    } finally {
      if (!disposed) setSyncBusy(false);
    }
  };

  const patchTmdb = async (patch: TmdbSettingsPatch) => {
    setTmdb((prev) => ({ ...prev, ...patch }));
    if (!isTauriRuntime()) return;
    try {
      const next = await ipc.metadataSetTmdbSettings(patch);
      if (!disposed) setTmdb(next);
    } catch (err) {
      if (!disposed) setPanelError(normalizeError(err));
    }
  };

  const saveTmdbKey = async (apiKey: string) => {
    if (!isTauriRuntime()) {
      setTmdb((prev) => ({
        ...prev,
        has_custom_api_key: apiKey.trim().length > 0,
        custom_api_key_hint: apiKey.trim() ? "••••" : null,
      }));
      setTmdbKeyDraft("");
      setTmdbKeyVisible(false);
      return;
    }
    try {
      const updated = await ipc.metadataSetTmdbApiKey(apiKey.trim());
      if (disposed) return;
      setTmdb(updated);
      setTmdbKeyDraft("");
      setTmdbKeyVisible(false);
      showToast(apiKey.trim() ? "TMDB API key saved" : "TMDB API key cleared");
    } catch (err) {
      if (!disposed) setPanelError(normalizeError(err));
    }
  };

  const patchMdbList = async (patch: MdbListSettingsPatch) => {
    setMdbList((prev) => ({ ...prev, ...patch }));
    if (!isTauriRuntime()) return;
    try {
      const next = await ipc.metadataSetMdbListSettings(patch);
      if (!disposed) setMdbList(next);
    } catch (err) {
      if (!disposed) setPanelError(normalizeError(err));
    }
  };

  const saveMdbKey = async (apiKey: string) => {
    if (!isTauriRuntime()) {
      setMdbList((prev) => ({
        ...prev,
        has_api_key: apiKey.trim().length > 0,
        api_key_hint: apiKey.trim() ? "••••" : null,
      }));
      setMdbKeyDraft("");
      setMdbKeyVisible(false);
      return;
    }
    try {
      const updated = await ipc.metadataSetMdbListApiKey(apiKey.trim());
      if (disposed) return;
      setMdbList(updated);
      setMdbKeyDraft("");
      setMdbKeyVisible(false);
      showToast(apiKey.trim() ? "MDBList API key saved" : "MDBList API key cleared");
    } catch (err) {
      if (!disposed) setPanelError(normalizeError(err));
    }
  };

  const toggleMdbProvider = (id: string) => {
    const current = mdblist().enabled_providers;
    const next = current.includes(id)
      ? current.filter((p) => p !== id)
      : [...current, id];
    void patchMdbList({ enabled_providers: next });
  };

  const scheduleOauthPoll = (deviceCode: string, intervalSec: number) => {
    stopOauthPoll();
    const delayMs = clampMdbListPollIntervalSeconds(intervalSec) * 1000;
    oauthTimer = window.setTimeout(() => {
      void pollMdbOauth(deviceCode, intervalSec);
    }, delayMs);
  };

  const pollMdbOauth = async (deviceCode: string, currentInterval: number) => {
    if (disposed || oauthSession()?.device_code !== deviceCode) return;
    try {
      const res = await ipc.metadataMdbListOauthPoll(deviceCode);
      if (disposed || oauthSession()?.device_code !== deviceCode) return;
      if (res.status === "authorized") {
        stopOauthPoll();
        setOauthSession(null);
        setOauthStatus(null);
        if (res.settings) setMdbList(res.settings);
        showToast("MDBList connected");
        return;
      }
      if (res.status === "denied" || res.status === "expired") {
        stopOauthPoll();
        setOauthSession(null);
        setOauthStatus(res.status === "denied" ? "Authorization denied." : "Code expired.");
        return;
      }
      const nextInterval = clampMdbListPollIntervalSeconds(
        res.status === "slow_down"
          ? Math.max(res.interval_seconds || currentInterval + 5, currentInterval + 5)
          : (res.interval_seconds || currentInterval),
      );
      setOauthStatus(
        res.status === "slow_down" ? "Waiting (slowing down poll)…" : "Waiting for approval…",
      );
      scheduleOauthPoll(deviceCode, nextInterval);
    } catch (err) {
      if (disposed) return;
      stopOauthPoll();
      setOauthStatus(normalizeError(err));
    }
  };

  const startMdbOauth = async () => {
    if (!isTauriRuntime()) {
      setOauthStatus("MDBList OAuth requires the desktop runtime.");
      return;
    }
    stopOauthPoll();
    setOauthStatus("Starting MDBList authorization…");
    try {
      const started = await ipc.metadataMdbListOauthStart();
      if (disposed) return;
      setOauthSession(started);
      setOauthStatus("Waiting for approval…");
      scheduleOauthPoll(started.device_code, started.interval || 5);
    } catch (err) {
      if (!disposed) setOauthStatus(normalizeError(err));
    }
  };

  const disconnectMdbOauth = async () => {
    stopOauthPoll();
    setOauthSession(null);
    setOauthStatus(null);
    try {
      const next = await ipc.metadataMdbListOauthDisconnect();
      if (disposed) return;
      setMdbList(next);
      showToast("MDBList disconnected");
    } catch (err) {
      if (!disposed) setPanelError(normalizeError(err));
    }
  };

  return (
    <div class={styles.wrap} data-focus-group="account-sync">
      <Show when={panelError()}>
        {(msg) => (
          <p class={styles.errorText} role="alert">
            {msg()}
          </p>
        )}
      </Show>

      {/* Account Card */}
      <section class={`${styles.card} nuvio-card-depth`}>
        <div class={styles.cardHeader}>
          <div class={styles.cardTitleGroup}>
            <span class={styles.iconBadge}>
              <IconUser size={18} />
            </span>
            <h2 class="type-title-large">Account</h2>
          </div>
          <span class={`${styles.badge} ${isSignedInAccount() ? styles.badgeOk : ""}`}>
            {props.auth.status === "loading"
              ? "Checking…"
              : props.auth.status === "authenticated"
                ? props.auth.is_anonymous
                  ? "Guest (Offline)"
                  : "Signed In"
                : "Signed Out"}
          </span>
        </div>

        <div class={styles.metaGrid}>
          <div class={styles.metaItem}>
            <span class="nuvio-label-xs" style={{ color: "var(--text-muted)" }}>
              Session
            </span>
            <span class={styles.metaValue}>{authDisplayLabel(props.auth)}</span>
          </div>
          <div class={styles.metaItem}>
            <span class="nuvio-label-xs" style={{ color: "var(--text-muted)" }}>
              Server
            </span>
            <span class={styles.metaValue}>
              {props.server.is_custom
                ? `Custom · ${serverHostLabel(props.server.backend_url, props.server.label)}`
                : "Official"}
            </span>
          </div>
        </div>

        <div class={styles.actionsRow}>
          <Show
            when={props.auth.status === "authenticated"}
            fallback={
              <button
                type="button"
                class={primitiveStyles.btnPrimary}
                data-focus-id="acct-sign-in"
                onClick={() => router.push({ name: "Auth" })}
              >
                Sign In
              </button>
            }
          >
            <button
              type="button"
              class={primitiveStyles.btnSecondary}
              data-focus-id="acct-sign-out"
              disabled={authBusy()}
              onClick={() => void handleSignOut()}
            >
              <IconLogOut size={16} />
              <span>Sign Out</span>
            </button>
          </Show>

          <button
            type="button"
            class={primitiveStyles.btnSecondary}
            data-focus-id="acct-switch-server"
            onClick={() => router.push({ name: "ServerConfig" })}
          >
            <IconServer size={16} />
            <span>Switch Server</span>
          </button>

          <button
            type="button"
            class={primitiveStyles.btnSecondary}
            data-focus-id="acct-switch-profile"
            onClick={() => router.push({ name: "ProfileSelection" })}
          >
            <IconUser size={16} />
            <span>Switch Profile</span>
          </button>

          <Show when={accountDeletionEnabled() && isSignedInAccount()}>
            <button
              type="button"
              class={primitiveStyles.btnDanger}
              data-focus-id="acct-delete"
              disabled={authBusy()}
              onClick={() => setDeleteOpen(true)}
            >
              <IconTrash size={16} />
              <span>Delete Account</span>
            </button>
          </Show>
        </div>
      </section>

      {/* Cloud Sync Card */}
      <section class={`${styles.card} nuvio-card-depth`}>
        <div class={styles.cardHeader}>
          <div class={styles.cardTitleGroup}>
            <span class={styles.iconBadge}>
              <IconCloud size={18} />
            </span>
            <h2 class="type-title-large">Cloud Sync</h2>
          </div>
          <span
            class={`${styles.badge} ${
              props.networkCondition === "online"
                ? styles.badgeOk
                : props.networkCondition === "no_internet" ||
                    props.networkCondition === "servers_unreachable"
                  ? styles.badgeWarn
                  : ""
            }`}
          >
            {networkText()}
          </span>
        </div>

        <div class={styles.metaGrid}>
          <div class={styles.metaItem}>
            <span class="nuvio-label-xs" style={{ color: "var(--text-muted)" }}>
              Last synced
            </span>
            <span class={styles.metaValue}>
              {formatSyncTimestamp(props.syncStatus?.last_synced_ms)}
            </span>
          </div>
          <div class={styles.metaItem}>
            <span class="nuvio-label-xs" style={{ color: "var(--text-muted)" }}>
              Status
            </span>
            <span class={styles.metaValue}>
              {syncBusy() || props.syncStatus?.refreshing
                ? "Refreshing…"
                : props.syncStatus?.error
                  ? props.syncStatus.error
                  : props.syncStatus?.last_ok
                    ? "Up to date"
                    : "Idle"}
            </span>
          </div>
        </div>

        <div class={styles.actionsRow}>
          <button
            type="button"
            class={primitiveStyles.btnPrimary}
            data-focus-id="sync-full-now"
            disabled={syncBusy() || Boolean(props.syncStatus?.refreshing)}
            onClick={() => void triggerSync("full")}
          >
            <Show when={syncBusy() || props.syncStatus?.refreshing} fallback={<IconRefresh size={16} />}>
              <LoadingArc size={16} />
            </Show>
            <span>Sync Now (Full)</span>
          </button>

          <button
            type="button"
            class={primitiveStyles.btnSecondary}
            data-focus-id="sync-activity-now"
            disabled={syncBusy() || Boolean(props.syncStatus?.refreshing)}
            onClick={() => void triggerSync("activity")}
          >
            Sync Activity
          </button>

          <button
            type="button"
            class={primitiveStyles.btnSecondary}
            data-focus-id="sync-network-refresh"
            onClick={() => void props.onRefreshNetwork()}
          >
            Check Connection
          </button>
        </div>
      </section>

      {/* TMDB Metadata Provider Card */}
      <section class={`${styles.card} nuvio-card-depth`}>
        <div class={styles.cardHeader}>
          <div class={styles.cardTitleGroup}>
            <span class={styles.iconBadge}>
              <span class="nuvio-label-xs" style={{ "font-weight": 700, "letter-spacing": "0.02em" }}>
                TM
              </span>
            </span>
            <h2 class="type-title-large">TMDB Enrichment</h2>
          </div>
          <PillSwitch
            label="Enable TMDB enrichment"
            focusId="tmdb-enabled"
            checked={tmdb().enabled}
            onToggle={(next) => void patchTmdb({ enabled: next })}
          />
        </div>

        <div class={styles.fieldRow}>
          <label class="nuvio-label-sm" for="tmdb-lang-select" style={{ color: "var(--text-secondary)" }}>
            Language
          </label>
          <select
            id="tmdb-lang-select"
            class={styles.select}
            data-focus-id="tmdb-language"
            value={tmdb().language}
            onChange={(e) => void patchTmdb({ language: e.currentTarget.value })}
          >
            <For each={TMDB_LANGUAGES}>
              {(lang) => <option value={lang.code}>{lang.label}</option>}
            </For>
          </select>
        </div>

        <div style={{ display: "flex", "flex-direction": "column", gap: "8px" }}>
          <div style={{ display: "flex", "justify-content": "space-between", "align-items": "center", "flex-wrap": "wrap", gap: "8px" }}>
            <span class="nuvio-label-sm" style={{ color: "var(--text-secondary)" }}>
              Custom API Key
            </span>
            <span class="nuvio-label-xs type-mono" style={{ color: tmdb().has_custom_api_key ? "var(--color-success)" : "var(--text-muted)" }}>
              {tmdb().has_custom_api_key
                ? `Configured (${tmdb().custom_api_key_hint ?? "hidden"})`
                : "Using default key"}
            </span>
          </div>
          <div class={styles.fieldRow}>
            <div class={styles.secretWrap}>
              <input
                type={tmdbKeyVisible() ? "text" : "password"}
                autocomplete="off"
                class={`${styles.input} ${styles.secretInput}`}
                data-focus-id="tmdb-api-key-input"
                placeholder="Enter new TMDB API key"
                value={tmdbKeyDraft()}
                onInput={(e) => setTmdbKeyDraft(e.currentTarget.value)}
              />
              <button
                type="button"
                class={styles.secretEyeBtn}
                aria-label={tmdbKeyVisible() ? "Hide TMDB API key" : "Show TMDB API key"}
                onClick={() => setTmdbKeyVisible((v) => !v)}
              >
                <Show when={tmdbKeyVisible()} fallback={<IconEye size={16} />}>
                  <IconEyeOff size={16} />
                </Show>
              </button>
            </div>
            <button
              type="button"
              class={primitiveStyles.btnPrimary}
              data-focus-id="tmdb-api-key-save"
              disabled={!tmdbKeyDraft().trim()}
              onClick={() => void saveTmdbKey(tmdbKeyDraft())}
            >
              Save Key
            </button>
            <Show when={tmdb().has_custom_api_key}>
              <button
                type="button"
                class={primitiveStyles.btnSecondary}
                data-focus-id="tmdb-api-key-clear"
                onClick={() => void saveTmdbKey("")}
              >
                Clear
              </button>
            </Show>
          </div>
        </div>

        <div class={styles.moduleGrid}>
          <For each={TMDB_MODULES}>
            {(mod) => (
              <div
                class={`${styles.moduleTile} ${!tmdb().enabled ? styles.toggleRowDisabled : ""}`}
              >
                <span>{mod.label}</span>
                <PillSwitch
                  label={mod.label}
                  disabled={!tmdb().enabled}
                  checked={tmdb()[mod.key]}
                  onToggle={(next) =>
                    void patchTmdb({ [mod.key]: next } as TmdbSettingsPatch)
                  }
                />
              </div>
            )}
          </For>
        </div>
      </section>

      {/* MDBList Ratings & OAuth Card */}
      <section class={`${styles.card} nuvio-card-depth`}>
        <div class={styles.cardHeader}>
          <div class={styles.cardTitleGroup}>
            <span class={styles.brandBadge}>
              <IconBrandMdbList size={28} />
            </span>
            <h2 class="type-title-large">MDBList Ratings</h2>
          </div>
          <PillSwitch
            label="Enable MDBList ratings"
            focusId="mdblist-enabled"
            checked={mdblist().enabled}
            onToggle={(next) => void patchMdbList({ enabled: next })}
          />
        </div>

        <div class={styles.toggleList}>
          <div class={styles.toggleRow}>
            <div>
              <div class="type-body-medium" style={{ "font-weight": 600 }}>
                Show ratings on Hero
              </div>
              <div class="nuvio-body-sm" style={{ color: "var(--text-muted)" }}>
                Display enabled external scores above the title synopsis.
              </div>
            </div>
            <PillSwitch
              label="Show ratings on Hero"
              focusId="mdblist-hero"
              checked={mdblist().show_on_hero}
              onToggle={(next) => void patchMdbList({ show_on_hero: next })}
            />
          </div>

          <div class={styles.toggleRow}>
            <div style={{ flex: 1 }}>
              <div class="type-body-medium" style={{ "font-weight": 600 }}>
                Watched threshold
              </div>
              <div class={styles.rangeRow} style={{ "margin-top": "8px" }}>
                <input
                  type="range"
                  min={80}
                  max={100}
                  step={1}
                  class={styles.range}
                  aria-label="MDBList watched threshold"
                  value={mdblist().watched_threshold_percent}
                  onInput={(e) =>
                    void patchMdbList({ watched_threshold_percent: Number(e.currentTarget.value) })
                  }
                />
                <span class="type-mono nuvio-label-sm">
                  {mdblist().watched_threshold_percent}%
                </span>
              </div>
            </div>
          </div>
        </div>

        <div class={styles.moduleGrid}>
          <For each={MDBLIST_PROVIDERS}>
            {(prov) => {
              const checked = () => mdblist().enabled_providers.includes(prov.id);
              return (
                <div class={styles.moduleTile}>
                  <span>{prov.label}</span>
                  <PillSwitch
                    label={prov.label}
                    checked={checked()}
                    onToggle={() => toggleMdbProvider(prov.id)}
                  />
                </div>
              );
            }}
          </For>
        </div>

        <div style={{ display: "flex", "flex-direction": "column", gap: "8px" }}>
          <div style={{ display: "flex", "justify-content": "space-between", "align-items": "center", "flex-wrap": "wrap", gap: "8px" }}>
            <span class="nuvio-label-sm" style={{ color: "var(--text-secondary)" }}>
              API Key
            </span>
            <span class="nuvio-label-xs type-mono" style={{ color: mdblist().has_api_key ? "var(--color-success)" : "var(--text-muted)" }}>
              {mdblist().has_api_key
                ? `Configured (${mdblist().api_key_hint ?? "hidden"})`
                : "Not set"}
            </span>
          </div>
          <div class={styles.fieldRow}>
            <div class={styles.secretWrap}>
              <input
                type={mdbKeyVisible() ? "text" : "password"}
                autocomplete="off"
                class={`${styles.input} ${styles.secretInput}`}
                data-focus-id="mdblist-api-key-input"
                placeholder="Enter new MDBList API key"
                value={mdbKeyDraft()}
                onInput={(e) => setMdbKeyDraft(e.currentTarget.value)}
              />
              <button
                type="button"
                class={styles.secretEyeBtn}
                aria-label={mdbKeyVisible() ? "Hide MDBList API key" : "Show MDBList API key"}
                onClick={() => setMdbKeyVisible((v) => !v)}
              >
                <Show when={mdbKeyVisible()} fallback={<IconEye size={16} />}>
                  <IconEyeOff size={16} />
                </Show>
              </button>
            </div>
            <button
              type="button"
              class={primitiveStyles.btnPrimary}
              data-focus-id="mdblist-api-key-save"
              disabled={!mdbKeyDraft().trim()}
              onClick={() => void saveMdbKey(mdbKeyDraft())}
            >
              Save Key
            </button>
            <Show when={mdblist().has_api_key}>
              <button
                type="button"
                class={primitiveStyles.btnSecondary}
                data-focus-id="mdblist-api-key-clear"
                onClick={() => void saveMdbKey("")}
              >
                Clear
              </button>
            </Show>
          </div>
        </div>

        {/* MDBList OAuth Device Flow */}
        <div
          class={`${styles.oauthPanel} ${oauthSession() ? styles.oauthPanelReady : ""}`}
        >
          <Show when={oauthSession()}>
            <Show when={oauthQrUri()}>
              {(uri) => (
                <div class={styles.oauthQrFrame}>
                  <img src={uri()} alt="MDBList OAuth QR code" class={styles.oauthQrImg} />
                </div>
              )}
            </Show>
          </Show>

          <div style={{ display: "flex", "flex-direction": "column", gap: "10px" }}>
            <div style={{ display: "flex", "justify-content": "space-between", "align-items": "center", gap: "10px", "flex-wrap": "wrap" }}>
              <span class="type-title-medium">MDBList Account (OAuth)</span>
              <Show when={mdblist().oauth_connected}>
                <span class={`${styles.badge} ${styles.badgeOk}`}>
                  <IconCheck size={13} />
                  <span>{mdblist().oauth_username || "Connected"}</span>
                </span>
              </Show>
            </div>

            <Show when={oauthSession()}>
              {(s) => (
                <div style={{ display: "flex", "flex-direction": "column", gap: "8px" }}>
                  <div class={styles.actionsRow}>
                    <span class={styles.codeMono}>{s().user_code}</span>
                    <button
                      type="button"
                      class={primitiveStyles.btnSecondary}
                      onClick={() => {
                        void ipc
                          .copyClipboard(s().user_code)
                          .then(() => showToast(`Copied ${s().user_code}`))
                          .catch((err) => showToast(normalizeError(err)));
                      }}
                    >
                      <IconCopy size={15} />
                      <span>Copy</span>
                    </button>
                  </div>
                  <div class={styles.actionsRow}>
                    <button
                      type="button"
                      class={primitiveStyles.btnPrimary}
                      onClick={() =>
                        void ipc.openExternalUrl(
                          s().verification_uri_complete || s().verification_uri,
                        )
                      }
                    >
                      <IconExternalLink size={16} />
                      <span>Open mdblist.com</span>
                    </button>
                    <button
                      type="button"
                      class={primitiveStyles.btnSecondary}
                      onClick={() => {
                        stopOauthPoll();
                        setOauthSession(null);
                        setOauthStatus(null);
                      }}
                    >
                      Cancel
                    </button>
                  </div>
                </div>
              )}
            </Show>

            <Show when={oauthStatus()}>
              {(msg) => (
                <span class="nuvio-body-sm" style={{ color: "var(--text-secondary)" }}>
                  {msg()}
                </span>
              )}
            </Show>

            <Show when={!oauthSession()}>
              <div class={styles.actionsRow}>
                <Show
                  when={mdblist().oauth_connected}
                  fallback={
                    <button
                      type="button"
                      class={primitiveStyles.btnPrimary}
                      data-focus-id="mdblist-oauth-start"
                      onClick={() => void startMdbOauth()}
                    >
                      Connect MDBList via OAuth
                    </button>
                  }
                >
                  <button
                    type="button"
                    class={primitiveStyles.btnDanger}
                    data-focus-id="mdblist-oauth-disconnect"
                    onClick={() => void disconnectMdbOauth()}
                  >
                    Disconnect
                  </button>
                </Show>
              </div>
            </Show>
          </div>
        </div>
      </section>

      <NuvioDialog
        open={deleteOpen()}
        title="Delete Account?"
        onClose={() => setDeleteOpen(false)}
        actions={
          <>
            <button
              type="button"
              class={primitiveStyles.btnSecondary}
              onClick={() => setDeleteOpen(false)}
            >
              Cancel
            </button>
            <button
              type="button"
              class={primitiveStyles.btnDanger}
              onClick={() => void handleDeleteAccount()}
            >
              Delete Permanently
            </button>
          </>
        }
      >
        <p class="type-body-medium" style={{ margin: 0, color: "var(--text-secondary)" }}>
          This permanently deletes your account and wipes local data. This cannot be undone.
        </p>
      </NuvioDialog>
    </div>
  );
}
