import { createEffect, createMemo, createSignal, createUniqueId, For, onCleanup, Show } from "solid-js";
import {
  IconCopy,
  IconExternalLink,
  IconEye,
  IconEyeOff,
  IconLogOut,
  IconRefresh,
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
import panelStyles from "./settings/SettingsPanels.module.css";
import styles from "./AccountSyncPanel.module.css";

export type AccountSyncSection = "all" | "account" | "tmdb" | "mdblist";

export interface AccountSyncPanelProps {
  auth: AuthStateDto;
  server: ServerStatusDto;
  networkCondition: NetworkConditionDto;
  syncStatus: SyncStatusDto | null;
  policy: Record<string, unknown>;
  activeProfileIndex: number;
  section?: AccountSyncSection;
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
  labelledBy?: string;
  checked: boolean;
  disabled?: boolean;
  focusId?: string;
  onToggle: (next: boolean) => void;
}) {
  return (
    <Switch
      checked={props.checked}
      disabled={props.disabled}
      ariaLabel={props.labelledBy ? undefined : props.label}
      ariaLabelledBy={props.labelledBy}
      focusId={props.focusId}
      onChange={props.onToggle}
    />
  );
}

export function AccountSyncPanel(props: AccountSyncPanelProps) {
  const uid = createUniqueId();
  const tmdbEnabledLabelId = `${uid}-tmdb-enabled-label`;
  const tmdbLangSelectId = `${uid}-tmdb-lang-select`;
  const mdbEnabledLabelId = `${uid}-mdblist-enabled-label`;
  const mdbHeroLabelId = `${uid}-mdblist-hero-label`;

  const activeSection = () => props.section ?? "all";
  const showAccount = () => activeSection() === "all" || activeSection() === "account";
  const showTmdb = () => activeSection() === "all" || activeSection() === "tmdb";
  const showMdbList = () => activeSection() === "all" || activeSection() === "mdblist";

  const [tmdb, setTmdb] = createSignal<TmdbSettingsDto>(DEFAULT_TMDB);
  const [mdblist, setMdbList] = createSignal<MdbListSettingsDto>(DEFAULT_MDBLIST);
  const [tmdbKeyDialogOpen, setTmdbKeyDialogOpen] = createSignal(false);
  const [tmdbKeyDraft, setTmdbKeyDraft] = createSignal("");
  const [tmdbKeyVisible, setTmdbKeyVisible] = createSignal(false);
  const [tmdbKeyBusy, setTmdbKeyBusy] = createSignal(false);
  const [tmdbKeyError, setTmdbKeyError] = createSignal<string | null>(null);
  const [mdbKeyDialogOpen, setMdbKeyDialogOpen] = createSignal(false);
  const [mdbKeyDraft, setMdbKeyDraft] = createSignal("");
  const [mdbKeyVisible, setMdbKeyVisible] = createSignal(false);
  const [mdbKeyBusy, setMdbKeyBusy] = createSignal(false);
  const [mdbKeyError, setMdbKeyError] = createSignal<string | null>(null);
  const [syncBusy, setSyncBusy] = createSignal(false);
  const [authBusy, setAuthBusy] = createSignal(false);
  const [deleteOpen, setDeleteOpen] = createSignal(false);
  const [panelError, setPanelError] = createSignal<string | null>(null);

  // MDBList OAuth device flow
  const [oauthSession, setOauthSession] = createSignal<MdbListDeviceAuthDto | null>(null);
  const [oauthStatus, setOauthStatus] = createSignal<string | null>(null);
  let oauthTimer: number | undefined;
  let oauthGen = 0;
  let tmdbKeySeq = 0;
  let mdbKeySeq = 0;
  let lastTmdbTriggerEl: HTMLElement | null = null;
  let lastMdbTriggerEl: HTMLElement | null = null;
  let didLoadSyncStatus = false;
  let disposed = false;
  let metadataLoadSeq = 0;
  let tmdbPatchSeq = 0;
  let mdbPatchSeq = 0;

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
    oauthGen += 1;
    if (oauthTimer !== undefined) {
      window.clearTimeout(oauthTimer);
      oauthTimer = undefined;
    }
  };

  const closeTmdbKeyDialog = () => {
    tmdbKeySeq += 1;
    const trigger = lastTmdbTriggerEl;
    lastTmdbTriggerEl = null;
    setTmdbKeyDialogOpen(false);
    setTmdbKeyDraft("");
    setTmdbKeyVisible(false);
    setTmdbKeyError(null);
    setTmdbKeyBusy(false);
    trigger?.focus();
  };

  const closeMdbKeyDialog = () => {
    mdbKeySeq += 1;
    const trigger = lastMdbTriggerEl;
    lastMdbTriggerEl = null;
    setMdbKeyDialogOpen(false);
    setMdbKeyDraft("");
    setMdbKeyVisible(false);
    setMdbKeyError(null);
    setMdbKeyBusy(false);
    trigger?.focus();
  };

  // Close transient dialogs and stop OAuth polling when section switches on a reused instance.
  let prevSection = activeSection();
  createEffect(() => {
    const sec = activeSection();
    if (sec === prevSection) return;
    prevSection = sec;
    setPanelError(null);
    setDeleteOpen(false);
    closeTmdbKeyDialog();
    closeMdbKeyDialog();
    if (sec !== "all" && sec !== "mdblist") {
      stopOauthPoll();
      setOauthSession(null);
      setOauthStatus(null);
    }
  });

  createEffect(() => {
    if (!isTauriRuntime() || !showAccount() || didLoadSyncStatus) return;
    didLoadSyncStatus = true;
    void ipc
      .syncGetStatus()
      .then((status) => {
        if (!disposed) props.onSyncStatusChange(status);
      })
      .catch(() => {
        didLoadSyncStatus = false;
      });
  });

  const loadMetadataSettings = (sec: AccountSyncSection) => {
    const wantTmdb = sec === "all" || sec === "tmdb";
    const wantMdb = sec === "all" || sec === "mdblist";
    if (!isTauriRuntime() || (!wantTmdb && !wantMdb)) return;
    const seq = ++metadataLoadSeq;
    void Promise.allSettled([
      wantTmdb ? ipc.metadataGetTmdbSettings() : Promise.resolve(null),
      wantMdb ? ipc.metadataGetMdbListSettings() : Promise.resolve(null),
    ]).then(([tmdbRes, mdbRes]) => {
      if (disposed || seq !== metadataLoadSeq) return;
      const errors: string[] = [];
      if (tmdbRes.status === "fulfilled" && tmdbRes.value) setTmdb(tmdbRes.value);
      else if (tmdbRes.status === "rejected") errors.push(`TMDB: ${normalizeError(tmdbRes.reason)}`);
      if (mdbRes.status === "fulfilled" && mdbRes.value) setMdbList(mdbRes.value);
      else if (mdbRes.status === "rejected") errors.push(`MDBList: ${normalizeError(mdbRes.reason)}`);
      if (errors.length > 0) setPanelError(errors.join(" · "));
      else setPanelError(null);
    });
  };

  // Reload profile-scoped TMDB/MDBList settings across auth, profile, sync, and section transitions.
  createEffect(() => {
    const sec = activeSection();
    const _authKey =
      props.auth.status === "authenticated"
        ? `auth:${props.auth.user_id}:${props.auth.is_anonymous}`
        : props.auth.status;
    const _profileIdx = props.activeProfileIndex;
    const _lastSynced = props.syncStatus?.last_synced_ms ?? 0;
    void _authKey;
    void _profileIdx;
    void _lastSynced;
    loadMetadataSettings(sec);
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
    const prev = tmdb();
    const seq = ++tmdbPatchSeq;
    setTmdb({ ...prev, ...patch });
    if (!isTauriRuntime()) return;
    try {
      const next = await ipc.metadataSetTmdbSettings(patch);
      if (!disposed && seq === tmdbPatchSeq) setTmdb(next);
    } catch (err) {
      if (!disposed && seq === tmdbPatchSeq) {
        setTmdb(prev);
        setPanelError(normalizeError(err));
      }
    }
  };

  const saveTmdbKey = async (apiKey: string) => {
    const trimmed = apiKey.trim();
    if (!isTauriRuntime()) {
      setTmdb((prev) => ({
        ...prev,
        has_custom_api_key: trimmed.length > 0,
        custom_api_key_hint: trimmed ? "••••" : null,
      }));
      closeTmdbKeyDialog();
      return;
    }
    const seq = ++tmdbKeySeq;
    setTmdbKeyBusy(true);
    setTmdbKeyError(null);
    try {
      const updated = await ipc.metadataSetTmdbApiKey(trimmed);
      if (disposed) return;
      setTmdb(updated);
      if (seq === tmdbKeySeq && tmdbKeyDialogOpen()) {
        closeTmdbKeyDialog();
      }
      showToast(trimmed ? "TMDB API key saved" : "TMDB API key cleared");
    } catch (err) {
      if (!disposed && seq === tmdbKeySeq) {
        setTmdbKeyError(normalizeError(err));
      }
    } finally {
      if (!disposed && seq === tmdbKeySeq) {
        setTmdbKeyBusy(false);
      }
    }
  };

  const patchMdbList = async (patch: MdbListSettingsPatch) => {
    const prev = mdblist();
    const seq = ++mdbPatchSeq;
    setMdbList({ ...prev, ...patch });
    if (!isTauriRuntime()) return;
    try {
      const next = await ipc.metadataSetMdbListSettings(patch);
      if (!disposed && seq === mdbPatchSeq) setMdbList(next);
    } catch (err) {
      if (!disposed && seq === mdbPatchSeq) {
        setMdbList(prev);
        setPanelError(normalizeError(err));
      }
    }
  };

  const saveMdbKey = async (apiKey: string) => {
    const trimmed = apiKey.trim();
    if (!isTauriRuntime()) {
      setMdbList((prev) => ({
        ...prev,
        has_api_key: trimmed.length > 0,
        api_key_hint: trimmed ? "••••" : null,
      }));
      closeMdbKeyDialog();
      return;
    }
    const seq = ++mdbKeySeq;
    setMdbKeyBusy(true);
    setMdbKeyError(null);
    try {
      const updated = await ipc.metadataSetMdbListApiKey(trimmed);
      if (disposed) return;
      setMdbList(updated);
      if (seq === mdbKeySeq && mdbKeyDialogOpen()) {
        closeMdbKeyDialog();
      }
      showToast(trimmed ? "MDBList API key saved" : "MDBList API key cleared");
    } catch (err) {
      if (!disposed && seq === mdbKeySeq) {
        setMdbKeyError(normalizeError(err));
      }
    } finally {
      if (!disposed && seq === mdbKeySeq) {
        setMdbKeyBusy(false);
      }
    }
  };

  const toggleMdbProvider = (id: string) => {
    const current = mdblist().enabled_providers;
    const next = current.includes(id)
      ? current.filter((p) => p !== id)
      : [...current, id];
    void patchMdbList({ enabled_providers: next });
  };

  const scheduleOauthPoll = (deviceCode: string, intervalSec: number, gen: number) => {
    if (oauthTimer !== undefined) {
      window.clearTimeout(oauthTimer);
      oauthTimer = undefined;
    }
    const delayMs = clampMdbListPollIntervalSeconds(intervalSec) * 1000;
    oauthTimer = window.setTimeout(() => {
      void pollMdbOauth(deviceCode, intervalSec, gen);
    }, delayMs);
  };

  const pollMdbOauth = async (deviceCode: string, currentInterval: number, gen: number) => {
    if (disposed || gen !== oauthGen || oauthSession()?.device_code !== deviceCode) return;
    try {
      const res = await ipc.metadataMdbListOauthPoll(deviceCode);
      if (disposed || gen !== oauthGen || oauthSession()?.device_code !== deviceCode) return;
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
      scheduleOauthPoll(deviceCode, nextInterval, gen);
    } catch (err) {
      if (disposed || gen !== oauthGen) return;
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
    const gen = oauthGen;
    setOauthStatus("Starting MDBList authorization…");
    try {
      const started = await ipc.metadataMdbListOauthStart();
      if (disposed || gen !== oauthGen) return;
      setOauthSession(started);
      setOauthStatus("Waiting for approval…");
      scheduleOauthPoll(started.device_code, started.interval || 5, gen);
    } catch (err) {
      if (!disposed && gen === oauthGen) setOauthStatus(normalizeError(err));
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
    <div class={panelStyles.panelStack} data-focus-group="account-sync">
      <Show when={panelError()}>
        {(msg) => (
          <div class={panelStyles.errorBox} role="alert" style={{ display: "flex", "align-items": "center", "justify-content": "space-between", gap: "12px" }}>
            <span style={{ margin: 0 }}>{msg()}</span>
            <button
              type="button"
              class={primitiveStyles.btnSecondary}
              onClick={() => loadMetadataSettings(activeSection())}
            >
              Retry
            </button>
          </div>
        )}
      </Show>

      {/* Account & Cloud Sync */}
      <Show when={showAccount()}>
        <div class={panelStyles.sectionBlock}>
          <span class={panelStyles.sectionLabel}>ACCOUNT</span>
          <section class={panelStyles.cardGrouped}>
            <div class={panelStyles.row}>
              <div class={panelStyles.rowInfo}>
                <span class={panelStyles.rowLabel}>Session</span>
                <span class={panelStyles.rowDesc}>{authDisplayLabel(props.auth)}</span>
              </div>
              <div class={panelStyles.rowControl}>
                <span class={styles.rowValueText}>
                  {props.auth.status === "loading"
                    ? "Checking…"
                    : props.auth.status === "authenticated"
                      ? props.auth.is_anonymous
                        ? "Guest (Offline)"
                        : "Signed In"
                      : "Signed Out"}
                </span>
              </div>
            </div>

            <button
              type="button"
              class={`${panelStyles.row} ${styles.actionRowBtn}`}
              data-focus-id="acct-switch-server"
              onClick={() => router.push({ name: "ServerConfig" })}
            >
              <div class={panelStyles.rowInfo}>
                <span class={panelStyles.rowLabel}>Server</span>
                <span class={panelStyles.rowDesc}>Choose official or custom backend server.</span>
              </div>
              <div class={panelStyles.rowControl}>
                <span class={styles.rowValueText}>
                  {props.server.is_custom
                    ? `Custom · ${serverHostLabel(props.server.backend_url, props.server.label)}`
                    : "Official"}
                </span>
              </div>
            </button>

            <button
              type="button"
              class={`${panelStyles.row} ${styles.actionRowBtn}`}
              data-focus-id="acct-switch-profile"
              onClick={() => router.push({ name: "ProfileSelection" })}
            >
              <div class={panelStyles.rowInfo}>
                <span class={panelStyles.rowLabel}>Switch Profile</span>
                <span class={panelStyles.rowDesc}>Change to a different profile.</span>
              </div>
              <div class={panelStyles.rowControl}>
                <IconUser size={16} />
              </div>
            </button>

            <div class={panelStyles.row}>
              <div class={panelStyles.rowInfo}>
                <span class={panelStyles.rowLabel}>
                  {props.auth.status === "authenticated" ? "Sign out" : "Sign in"}
                </span>
                <span class={panelStyles.rowDesc}>
                  {props.auth.status === "authenticated"
                    ? "Disconnect this session from your account."
                    : "Sign in to sync library, progress, and settings."}
                </span>
              </div>
              <div class={panelStyles.rowControl}>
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
                </div>
              </div>
            </div>

            <Show when={accountDeletionEnabled() && isSignedInAccount()}>
              <div class={panelStyles.row}>
                <div class={panelStyles.rowInfo}>
                  <span class={panelStyles.rowLabel}>Delete Account</span>
                  <span class={panelStyles.rowDesc}>
                    Permanently delete your account and wipe local data.
                  </span>
                </div>
                <div class={panelStyles.rowControl}>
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
                </div>
              </div>
            </Show>
          </section>
        </div>

        <div class={panelStyles.sectionBlock}>
          <span class={panelStyles.sectionLabel}>CLOUD SYNC</span>
          <section class={panelStyles.cardGrouped}>
            <div class={panelStyles.row}>
              <div class={panelStyles.rowInfo}>
                <span class={panelStyles.rowLabel}>Connection</span>
                <span class={panelStyles.rowDesc}>
                  {syncBusy() || props.syncStatus?.refreshing
                    ? "Refreshing…"
                    : props.syncStatus?.error
                      ? props.syncStatus.error
                      : props.syncStatus?.last_ok
                        ? "Up to date"
                        : "Idle"}
                </span>
              </div>
              <div class={panelStyles.rowControl}>
                <span class={styles.rowValueText}>{networkText()}</span>
                <button
                  type="button"
                  class={primitiveStyles.btnSecondary}
                  data-focus-id="sync-network-refresh"
                  onClick={() => void props.onRefreshNetwork()}
                >
                  Check Connection
                </button>
              </div>
            </div>

            <div class={panelStyles.row}>
              <div class={panelStyles.rowInfo}>
                <span class={panelStyles.rowLabel}>Last synced</span>
                <span class={panelStyles.rowDesc}>
                  {formatSyncTimestamp(props.syncStatus?.last_synced_ms)}
                </span>
              </div>
              <div class={panelStyles.rowControl}>
                <div class={styles.actionsRow}>
                  <button
                    type="button"
                    class={primitiveStyles.btnSecondary}
                    data-focus-id="sync-activity-now"
                    disabled={!isSignedInAccount() || syncBusy() || Boolean(props.syncStatus?.refreshing)}
                    onClick={() => void triggerSync("activity")}
                  >
                    Sync Activity
                  </button>
                  <button
                    type="button"
                    class={primitiveStyles.btnPrimary}
                    data-focus-id="sync-full-now"
                    disabled={!isSignedInAccount() || syncBusy() || Boolean(props.syncStatus?.refreshing)}
                    onClick={() => void triggerSync("full")}
                  >
                    <Show
                      when={syncBusy() || props.syncStatus?.refreshing}
                      fallback={<IconRefresh size={16} />}
                    >
                      <LoadingArc size={16} />
                    </Show>
                    <span>Sync Now (Full)</span>
                  </button>
                </div>
              </div>
            </div>
          </section>
        </div>
      </Show>

      {/* TMDB Metadata Provider */}
      <Show when={showTmdb()}>
        <div class={panelStyles.sectionBlock}>
          <span class={panelStyles.sectionLabel}>TMDB ENRICHMENT</span>
          <section class={panelStyles.cardGrouped}>
            <div class={`${panelStyles.row} ${panelStyles.switchRow}`}>
              <div class={panelStyles.rowInfo}>
                <span id={tmdbEnabledLabelId} class={panelStyles.rowLabel}>
                  Enable TMDB enrichment
                </span>
                <span class={panelStyles.rowDesc}>
                  Fetch artwork, metadata, credits, and episode details from TMDB.
                </span>
              </div>
              <div class={panelStyles.rowControl}>
                <PillSwitch
                  label="Enable TMDB enrichment"
                  labelledBy={tmdbEnabledLabelId}
                  focusId="tmdb-enabled"
                  checked={tmdb().enabled}
                  onToggle={(next) => void patchTmdb({ enabled: next })}
                />
              </div>
            </div>

            <div class={panelStyles.row}>
              <div class={panelStyles.rowInfo}>
                <label class={panelStyles.rowLabel} for={tmdbLangSelectId}>
                  Language
                </label>
                <span class={panelStyles.rowDesc}>Preferred language for titles and synopses.</span>
              </div>
              <div class={panelStyles.rowControl}>
                <select
                  id={tmdbLangSelectId}
                  class={panelStyles.select}
                  data-focus-id="tmdb-language"
                  value={tmdb().language}
                  onChange={(e) => void patchTmdb({ language: e.currentTarget.value })}
                >
                  <For each={TMDB_LANGUAGES}>
                    {(lang) => <option value={lang.code}>{lang.label}</option>}
                  </For>
                </select>
              </div>
            </div>

            <button
              type="button"
              class={`${panelStyles.row} ${styles.actionRowBtn}`}
              data-focus-id="tmdb-api-key-open"
              onClick={(e) => {
                lastTmdbTriggerEl = e.currentTarget;
                setTmdbKeyDraft("");
                setTmdbKeyVisible(false);
                setTmdbKeyError(null);
                setTmdbKeyDialogOpen(true);
              }}
            >
              <div class={panelStyles.rowInfo}>
                <span class={panelStyles.rowLabel}>Custom API Key</span>
                <span class={panelStyles.rowDesc}>
                  Optional personal TMDB API key override stored locally.
                </span>
              </div>
              <div class={panelStyles.rowControl}>
                <span class={styles.rowValueText}>
                  {tmdb().has_custom_api_key
                    ? `Configured (${tmdb().custom_api_key_hint ?? "hidden"})`
                    : "Default key"}
                </span>
              </div>
            </button>
          </section>
        </div>

        <div class={panelStyles.sectionBlock}>
          <span class={panelStyles.sectionLabel}>METADATA MODULES</span>
          <section class={panelStyles.cardGrouped}>
            <For each={TMDB_MODULES}>
              {(mod) => {
                const labelId = `${uid}-tmdb-mod-${mod.key}`;
                return (
                  <div
                    class={`${panelStyles.row} ${panelStyles.switchRow} ${
                      !tmdb().enabled ? styles.rowDisabled : ""
                    }`}
                  >
                    <div class={panelStyles.rowInfo}>
                      <span id={labelId} class={panelStyles.rowLabel}>
                        {mod.label}
                      </span>
                    </div>
                    <div class={panelStyles.rowControl}>
                      <PillSwitch
                        label={mod.label}
                        labelledBy={labelId}
                        disabled={!tmdb().enabled}
                        checked={tmdb()[mod.key]}
                        onToggle={(next) =>
                          void patchTmdb({ [mod.key]: next } as TmdbSettingsPatch)
                        }
                      />
                    </div>
                  </div>
                );
              }}
            </For>
          </section>
        </div>
      </Show>

      {/* MDBList Ratings & OAuth */}
      <Show when={showMdbList()}>
        <div class={panelStyles.sectionBlock}>
          <span class={panelStyles.sectionLabel}>MDBLIST RATINGS</span>
          <section class={panelStyles.cardGrouped}>
            <div class={`${panelStyles.row} ${panelStyles.switchRow}`}>
              <div class={panelStyles.rowInfo}>
                <span id={mdbEnabledLabelId} class={panelStyles.rowLabel}>
                  Enable MDBList ratings
                </span>
                <span class={panelStyles.rowDesc}>
                  Fetch external ratings from IMDb, Rotten Tomatoes, Metacritic, and more.
                </span>
              </div>
              <div class={panelStyles.rowControl}>
                <PillSwitch
                  label="Enable MDBList ratings"
                  labelledBy={mdbEnabledLabelId}
                  focusId="mdblist-enabled"
                  checked={mdblist().enabled}
                  onToggle={(next) => void patchMdbList({ enabled: next })}
                />
              </div>
            </div>

            <div class={`${panelStyles.row} ${panelStyles.switchRow}`}>
              <div class={panelStyles.rowInfo}>
                <span id={mdbHeroLabelId} class={panelStyles.rowLabel}>
                  Show ratings on Hero
                </span>
                <span class={panelStyles.rowDesc}>
                  Display enabled external scores above the title synopsis.
                </span>
              </div>
              <div class={panelStyles.rowControl}>
                <PillSwitch
                  label="Show ratings on Hero"
                  labelledBy={mdbHeroLabelId}
                  focusId="mdblist-hero"
                  checked={mdblist().show_on_hero}
                  onToggle={(next) => void patchMdbList({ show_on_hero: next })}
                />
              </div>
            </div>

            <div class={panelStyles.row}>
              <div class={panelStyles.rowInfo}>
                <span class={panelStyles.rowLabel}>Watched threshold</span>
                <span class={panelStyles.rowDesc}>
                  Completion percentage used when syncing watched status.
                </span>
              </div>
              <div class={panelStyles.rowControl}>
                <div class={panelStyles.sliderWrap}>
                  <input
                    type="range"
                    min={80}
                    max={100}
                    step={1}
                    class={panelStyles.slider}
                    aria-label="MDBList watched threshold"
                    value={mdblist().watched_threshold_percent}
                    onInput={(e) =>
                      void patchMdbList({ watched_threshold_percent: Number(e.currentTarget.value) })
                    }
                  />
                  <span class={panelStyles.monoVal}>
                    {mdblist().watched_threshold_percent}%
                  </span>
                </div>
              </div>
            </div>
          </section>
        </div>

        <div class={panelStyles.sectionBlock}>
          <span class={panelStyles.sectionLabel}>ACCOUNT &amp; API KEY</span>
          <section class={panelStyles.cardGrouped}>
            <button
              type="button"
              class={`${panelStyles.row} ${styles.actionRowBtn}`}
              data-focus-id="mdblist-api-key-open"
              onClick={(e) => {
                lastMdbTriggerEl = e.currentTarget;
                setMdbKeyDraft("");
                setMdbKeyVisible(false);
                setMdbKeyError(null);
                setMdbKeyDialogOpen(true);
              }}
            >
              <div class={panelStyles.rowInfo}>
                <span class={panelStyles.rowLabel}>API Key</span>
                <span class={panelStyles.rowDesc}>Stored locally on this device.</span>
              </div>
              <div class={panelStyles.rowControl}>
                <span class={styles.rowValueText}>
                  {mdblist().has_api_key
                    ? `Configured (${mdblist().api_key_hint ?? "hidden"})`
                    : "Not set"}
                </span>
              </div>
            </button>

            <div class={panelStyles.row}>
              <div class={panelStyles.rowInfo}>
                <span class={panelStyles.rowLabel}>MDBList Account (OAuth)</span>
                <span class={panelStyles.rowDesc}>
                  {oauthStatus() ||
                    (mdblist().oauth_connected
                      ? `Connected as ${mdblist().oauth_username || "MDBList user"}`
                      : "Connect your MDBList account in the browser.")}
                </span>
              </div>
              <div class={panelStyles.rowControl}>
                <Show when={!oauthSession()}>
                  <Show
                    when={mdblist().oauth_connected}
                    fallback={
                      <button
                        type="button"
                        class={primitiveStyles.btnPrimary}
                        data-focus-id="mdblist-oauth-start"
                        onClick={() => void startMdbOauth()}
                      >
                        Connect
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
                </Show>
              </div>
            </div>

            <Show when={oauthSession()}>
              {(s) => (
                <div class={panelStyles.row}>
                  <div class={`${styles.oauthPanel} ${styles.oauthPanelReady}`} style={{ width: "100%" }}>
                    <Show when={oauthQrUri()}>
                      {(uri) => (
                        <div class={styles.oauthQrFrame}>
                          <img src={uri()} alt="MDBList OAuth QR code" class={styles.oauthQrImg} />
                        </div>
                      )}
                    </Show>
                    <div style={{ display: "flex", "flex-direction": "column", gap: "10px" }}>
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
                  </div>
                </div>
              )}
            </Show>
          </section>
        </div>

        <div class={panelStyles.sectionBlock}>
          <span class={panelStyles.sectionLabel}>RATING PROVIDERS</span>
          <section class={panelStyles.cardGrouped}>
            <For each={MDBLIST_PROVIDERS}>
              {(prov) => {
                const checked = () => mdblist().enabled_providers.includes(prov.id);
                const labelId = `${uid}-mdblist-prov-${prov.id}`;
                return (
                  <div class={`${panelStyles.row} ${panelStyles.switchRow}`}>
                    <div class={panelStyles.rowInfo}>
                      <span id={labelId} class={panelStyles.rowLabel}>
                        {prov.label}
                      </span>
                    </div>
                    <div class={panelStyles.rowControl}>
                      <PillSwitch
                        label={prov.label}
                        labelledBy={labelId}
                        checked={checked()}
                        onToggle={() => toggleMdbProvider(prov.id)}
                      />
                    </div>
                  </div>
                );
              }}
            </For>
          </section>
        </div>
      </Show>

      {/* TMDB API Key Dialog */}
      <NuvioDialog
        open={tmdbKeyDialogOpen()}
        title="TMDB API Key"
        onClose={closeTmdbKeyDialog}
        actions={
          <>
            <Show when={tmdb().has_custom_api_key}>
              <button
                type="button"
                class={primitiveStyles.btnSecondary}
                data-focus-id="tmdb-api-key-clear"
                disabled={tmdbKeyBusy()}
                onClick={() => void saveTmdbKey("")}
              >
                Clear
              </button>
            </Show>
            <button
              type="button"
              class={primitiveStyles.btnSecondary}
              disabled={tmdbKeyBusy()}
              onClick={closeTmdbKeyDialog}
            >
              Cancel
            </button>
            <button
              type="button"
              class={primitiveStyles.btnPrimary}
              data-focus-id="tmdb-api-key-save"
              disabled={tmdbKeyBusy() || !tmdbKeyDraft().trim()}
              onClick={() => void saveTmdbKey(tmdbKeyDraft())}
            >
              {tmdbKeyBusy() ? "Saving…" : "Save Key"}
            </button>
          </>
        }
      >
        <div style={{ display: "flex", "flex-direction": "column", gap: "10px" }}>
          <Show when={tmdbKeyError()}>
            {(msg) => (
              <p class={panelStyles.errorBox} role="alert" style={{ margin: 0 }}>
                {msg()}
              </p>
            )}
          </Show>
          <div class={styles.secretWrap}>
            <input
              type={tmdbKeyVisible() ? "text" : "password"}
              autocomplete="off"
              spellcheck={false}
              class={`${styles.input} ${styles.secretInput}`}
              data-focus-id="tmdb-api-key-input"
              aria-label="TMDB API key"
              placeholder="Enter new TMDB API key"
              value={tmdbKeyDraft()}
              onInput={(e) => setTmdbKeyDraft(e.currentTarget.value)}
            />
            <button
              type="button"
              class={styles.secretEyeBtn}
              aria-label={tmdbKeyVisible() ? "Hide TMDB API key" : "Show TMDB API key"}
              aria-pressed={tmdbKeyVisible()}
              onClick={() => setTmdbKeyVisible((v) => !v)}
            >
              <Show when={tmdbKeyVisible()} fallback={<IconEye size={16} />}>
                <IconEyeOff size={16} />
              </Show>
            </button>
          </div>
        </div>
      </NuvioDialog>

      {/* MDBList API Key Dialog */}
      <NuvioDialog
        open={mdbKeyDialogOpen()}
        title="MDBList API Key"
        onClose={closeMdbKeyDialog}
        actions={
          <>
            <Show when={mdblist().has_api_key}>
              <button
                type="button"
                class={primitiveStyles.btnSecondary}
                data-focus-id="mdblist-api-key-clear"
                disabled={mdbKeyBusy()}
                onClick={() => void saveMdbKey("")}
              >
                Clear
              </button>
            </Show>
            <button
              type="button"
              class={primitiveStyles.btnSecondary}
              disabled={mdbKeyBusy()}
              onClick={closeMdbKeyDialog}
            >
              Cancel
            </button>
            <button
              type="button"
              class={primitiveStyles.btnPrimary}
              data-focus-id="mdblist-api-key-save"
              disabled={mdbKeyBusy() || !mdbKeyDraft().trim()}
              onClick={() => void saveMdbKey(mdbKeyDraft())}
            >
              {mdbKeyBusy() ? "Saving…" : "Save Key"}
            </button>
          </>
        }
      >
        <div style={{ display: "flex", "flex-direction": "column", gap: "10px" }}>
          <Show when={mdbKeyError()}>
            {(msg) => (
              <p class={panelStyles.errorBox} role="alert" style={{ margin: 0 }}>
                {msg()}
              </p>
            )}
          </Show>
          <div class={styles.secretWrap}>
            <input
              type={mdbKeyVisible() ? "text" : "password"}
              autocomplete="off"
              spellcheck={false}
              class={`${styles.input} ${styles.secretInput}`}
              data-focus-id="mdblist-api-key-input"
              aria-label="MDBList API key"
              placeholder="Enter new MDBList API key"
              value={mdbKeyDraft()}
              onInput={(e) => setMdbKeyDraft(e.currentTarget.value)}
            />
            <button
              type="button"
              class={styles.secretEyeBtn}
              aria-label={mdbKeyVisible() ? "Hide MDBList API key" : "Show MDBList API key"}
              aria-pressed={mdbKeyVisible()}
              onClick={() => setMdbKeyVisible((v) => !v)}
            >
              <Show when={mdbKeyVisible()} fallback={<IconEye size={16} />}>
                <IconEyeOff size={16} />
              </Show>
            </button>
          </div>
        </div>
      </NuvioDialog>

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
