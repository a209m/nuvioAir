import { createSignal, onCleanup, onMount, Show } from "solid-js";
import {
  IconBrandMdbList,
  IconCopy,
  IconExternalLink,
  IconRefresh,
} from "../../core/icons";
import { ipc, isTauriRuntime, normalizeError } from "../../core/ipc";
import { formatSyncTimestamp, safeSvgDataUri } from "../../core/phase2Helpers";
import { safeHttpsUrl } from "../../core/updateDialogHelpers";
import {
  trackersGetStatus,
  trackersSetSettings,
  trackersSimklAuthPoll,
  trackersSimklAuthStart,
  trackersSimklDisconnect,
  trackersSyncNow,
  trackersTraktAuthPoll,
  trackersTraktAuthStart,
  trackersTraktDisconnect,
  type SimklRewatchMode,
  type TrackerDeviceAuthDto,
  type TrackerProviderId,
  type TrackersStatusDto,
  type TrackerSyncSettingsPatch,
} from "../../core/phase78Ipc";
import { LoadingArc, primitiveStyles, showToast, Switch } from "../Primitives";
import styles from "./SettingsPanels.module.css";

interface PendingAuthState {
  provider: "trakt" | "simkl";
  session: TrackerDeviceAuthDto;
}

function SwitchControl(props: {
  label: string;
  checked: boolean;
  onToggle: () => void;
}) {
  return (
    <Switch
      checked={props.checked}
      ariaLabel={props.label}
      onChange={() => props.onToggle()}
    />
  );
}

export function TrackersPanel(props: { onOpenMdbListSettings?: () => void }) {
  const [status, setStatus] = createSignal<TrackersStatusDto | null>(null);
  const [loading, setLoading] = createSignal(true);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [pendingAuth, setPendingAuth] = createSignal<PendingAuthState | null>(null);

  let disposed = false;
  let pollGen = 0;
  let pollTimer: number | undefined;
  let refreshSeq = 0;

  const stopPolling = () => {
    pollGen += 1;
    if (pollTimer !== undefined) {
      window.clearTimeout(pollTimer);
      pollTimer = undefined;
    }
  };

  const refresh = async (opts?: { preserveError?: boolean; guardPolicySeq?: number }) => {
    const seq = ++refreshSeq;
    if (!opts?.preserveError) setError(null);
    try {
      const next = await trackersGetStatus();
      if (disposed || seq !== refreshSeq) return;
      if (opts?.guardPolicySeq !== undefined && opts.guardPolicySeq !== patchPolicySeq) {
        setStatus((prev) =>
          prev ? { ...next, sync_settings: prev.sync_settings } : next,
        );
      } else {
        setStatus(next);
      }
    } catch (err) {
      if (!disposed && seq === refreshSeq && !opts?.preserveError) setError(normalizeError(err));
    } finally {
      if (!disposed && seq === refreshSeq) setLoading(false);
    }
  };

  onMount(() => {
    void refresh();
  });

  onCleanup(() => {
    disposed = true;
    stopPolling();
  });

  const startDeviceAuth = async (provider: "trakt" | "simkl") => {
    stopPolling();
    setBusy(true);
    setError(null);
    try {
      const session =
        provider === "trakt" ? await trackersTraktAuthStart() : await trackersSimklAuthStart();
      if (disposed) return;
      setPendingAuth({ provider, session });

      const gen = pollGen;
      const intervalMs = Math.max(2, Math.min(30, session.interval_secs || 5)) * 1000;
      const deadlineMs = Date.now() + Math.max(30, session.expires_in || 600) * 1000;

      const tick = async () => {
        if (disposed || gen !== pollGen) return;
        if (Date.now() > deadlineMs) {
          setPendingAuth(null);
          setError(`${provider === "trakt" ? "Trakt" : "Simkl"} authorization code expired.`);
          return;
        }
        try {
          const res =
            provider === "trakt" ? await trackersTraktAuthPoll() : await trackersSimklAuthPoll();
          if (disposed || gen !== pollGen) return;
          if (res.status === "authorized") {
            setPendingAuth(null);
            showToast(
              `Connected ${provider === "trakt" ? "Trakt" : "Simkl"}${res.username ? ` as ${res.username}` : ""}`,
            );
            await refresh();
            return;
          }
          if (res.status === "expired" || res.status === "denied") {
            setPendingAuth(null);
            setError(
              `${provider === "trakt" ? "Trakt" : "Simkl"} authorization ${res.status}.`,
            );
            return;
          }
        } catch (err) {
          if (!disposed && gen === pollGen) setError(normalizeError(err));
        }
        if (!disposed && gen === pollGen) {
          pollTimer = window.setTimeout(() => void tick(), intervalMs);
        }
      };

      pollTimer = window.setTimeout(() => void tick(), intervalMs);
    } catch (err) {
      if (!disposed) setError(normalizeError(err));
    } finally {
      if (!disposed) setBusy(false);
    }
  };

  const disconnect = async (provider: "trakt" | "simkl") => {
    stopPolling();
    if (pendingAuth()?.provider === provider) setPendingAuth(null);
    setBusy(true);
    setError(null);
    try {
      const next =
        provider === "trakt"
          ? await trackersTraktDisconnect()
          : await trackersSimklDisconnect();
      if (!disposed) {
        setStatus(next);
        showToast(`Disconnected ${provider === "trakt" ? "Trakt" : "Simkl"}`);
      }
    } catch (err) {
      if (!disposed) setError(normalizeError(err));
    } finally {
      if (!disposed) setBusy(false);
    }
  };

  const syncNow = async (provider: TrackerProviderId | null) => {
    setBusy(true);
    setError(null);
    try {
      const next = await trackersSyncNow(provider);
      if (!disposed) {
        setStatus(next);
        showToast(provider ? `Synced ${provider}` : "Synced all trackers");
      }
    } catch (err) {
      if (!disposed) setError(normalizeError(err));
    } finally {
      if (!disposed) setBusy(false);
    }
  };

  let patchPolicySeq = 0;

  const patchPolicy = async (patch: TrackerSyncSettingsPatch) => {
    const cur = status();
    if (!cur) return;
    const seq = ++patchPolicySeq;
    const prevSettings = cur.sync_settings;
    setStatus({ ...cur, sync_settings: { ...prevSettings, ...patch } });
    setError(null);
    try {
      const saved = await trackersSetSettings(patch);
      if (!disposed && seq === patchPolicySeq) {
        setStatus((prev) => (prev ? { ...prev, sync_settings: saved } : prev));
      }
    } catch (err) {
      if (!disposed && seq === patchPolicySeq) {
        setStatus((prev) => (prev ? { ...prev, sync_settings: prevSettings } : prev));
        setError(normalizeError(err));
        await refresh({ preserveError: true, guardPolicySeq: seq });
      }
    }
  };

  const copyText = async (val: string) => {
    try {
      if (isTauriRuntime()) {
        await ipc.copyClipboard(val);
      } else if (typeof navigator !== "undefined" && navigator.clipboard) {
        await navigator.clipboard.writeText(val);
      }
      if (!disposed) showToast(`Copied ${val}`);
    } catch (err) {
      if (!disposed) setError(normalizeError(err));
    }
  };

  const openVerification = (url: string) => {
    const safe = safeHttpsUrl(url);
    if (!safe) return;
    if (isTauriRuntime()) {
      void ipc.openExternalUrl(safe).catch((err) => {
        if (!disposed) setError(normalizeError(err));
      });
    } else if (typeof window !== "undefined") {
      window.open(safe, "_blank", "noopener,noreferrer");
    }
  };

  const simklIsPaid = () => {
    const plan = (status()?.simkl.plan || "").toLowerCase();
    return plan === "pro" || plan === "vip";
  };

  return (
    <div class={styles.panelStack}>
      <Show when={error()}>
        {(msg) => (
          <div class={styles.errorBox} role="alert">
            {msg()}
          </div>
        )}
      </Show>

      <Show
        when={!loading() && status()}
        fallback={
          <div class={`${styles.card} nuvio-card-depth`} style={{ "align-items": "center", padding: "32px" }}>
            <LoadingArc size={24} />
          </div>
        }
      >
        {(st) => (
          <>
            <div class={`${styles.sectionBlock} ${styles.trackerStack}`}>
              <span class={styles.sectionLabelPlainCase}>Accounts</span>

              {/* Trakt full-width gradient banner card (TrackingProviderCards.kt) */}
              <section class={`${styles.trackerCard} ${styles.trackerCardTrakt}`}>
                <span class={`${styles.trackerWatermark} ${styles.trackerWatermarkTrakt}`} aria-hidden="true">
                  <svg width="137" height="137" viewBox="2 2 96 96" fill="none">
                    <rect x="6" y="6" width="88" height="88" rx="22" stroke="currentColor" stroke-width="7" />
                    <path d="M27 52l14 14 34-34" stroke="currentColor" stroke-width="7" stroke-linecap="round" stroke-linejoin="round" />
                    <path d="M40 50l10 10 24-24" stroke="currentColor" stroke-width="5" stroke-linecap="round" stroke-linejoin="round" />
                  </svg>
                </span>
                <div class={styles.trackerContent}>
                  <span class={styles.trackerWordmarkTrakt}>trakt</span>
                  <p class={styles.trackerDesc}>
                    {st().trakt.connected
                      ? `Connected${st().trakt.username ? ` as ${st().trakt.username}` : ""} · Last synced ${formatSyncTimestamp(st().trakt.last_synced_ms)}`
                      : "Sync your watchlist, watch progress, continue watching, scrobbles, and personal lists with Trakt."}
                  </p>
                  <Show when={st().trakt.rate_limited}>
                    <span class={`${styles.badge} ${styles.badgeWarn}`} style={{ width: "fit-content" }}>
                      Rate limited
                    </span>
                  </Show>
                  <Show
                    when={st().trakt.connected}
                    fallback={
                      <button
                        type="button"
                        class={styles.trackerPillBtn}
                        disabled={busy()}
                        onClick={() => void startDeviceAuth("trakt")}
                      >
                        Connect Trakt
                      </button>
                    }
                  >
                    <button
                      type="button"
                      class={styles.trackerPillBtn}
                      disabled={busy()}
                      onClick={() => void syncNow("trakt")}
                    >
                      <IconRefresh size={15} />
                      Sync Now
                    </button>
                    <div class={styles.trackerFooterRow}>
                      <button
                        type="button"
                        class={styles.trackerTextLink}
                        disabled={busy()}
                        onClick={() => void disconnect("trakt")}
                      >
                        Disconnect
                      </button>
                    </div>
                  </Show>

                  <Show when={pendingAuth()?.provider === "trakt" ? pendingAuth()!.session : null}>
                    {(sess) => (
                      <div class={styles.qrRow}>
                        <Show when={safeSvgDataUri(sess().qr_svg)}>
                          {(uri) => (
                            <div class={styles.qrFrame}>
                              <img src={uri()} alt="Trakt device login QR code" />
                            </div>
                          )}
                        </Show>
                        <div class={styles.panelStack} style={{ gap: "10px", flex: "1" }}>
                          <span class={styles.rowDesc}>Scan or enter this code on Trakt:</span>
                          <span class={styles.codeDisplay}>{sess().user_code}</span>
                          <div class={styles.btnRow}>
                            <button
                              type="button"
                              class={primitiveStyles.btnSecondary}
                              onClick={() => void copyText(sess().user_code)}
                            >
                              <IconCopy size={14} />
                              Copy Code
                            </button>
                            <button
                              type="button"
                              class={primitiveStyles.btnSecondary}
                              onClick={() => openVerification(sess().verification_url)}
                            >
                              <IconExternalLink size={14} />
                              Open Link
                            </button>
                            <button
                              type="button"
                              class={primitiveStyles.btnSecondary}
                              onClick={() => {
                                stopPolling();
                                setPendingAuth(null);
                              }}
                            >
                              Cancel
                            </button>
                          </div>
                        </div>
                      </div>
                    )}
                  </Show>
                </div>
              </section>

              {/* Simkl full-width dark gradient banner card */}
              <section class={`${styles.trackerCard} ${styles.trackerCardSimkl}`}>
                <span class={`${styles.trackerWatermark} ${styles.trackerWatermarkSimkl}`} aria-hidden="true">
                  <svg width="148" height="148" viewBox="0 0 1536 1536" fill="currentColor">
                    <path d="M205.832 970.284c0 35.322 1.82 65.9 5.433 91.774 6.709 53.176 28.198 94.359 64.507 123.51 33.579 27.302 88.907 45.656 165.984 55.065 63.178 7.983 165.983 11.993 308.45 11.993 234.287 0 377.455-7.982 429.428-23.947 52.859-15.964 90.936-45.77 114.232-89.46 23.295-44.153 34.944-113.446 34.944-207.843 0-84.525-11.907-145.798-35.645-183.858-15.702-25.836-36.64-45.772-62.885-59.885-26.244-14.074-61.52-24.64-105.9-31.697-43.937-7.018-145.452-12.917-304.58-17.622-175.752-5.63-274.576-11.49-296.545-17.584-26.024-7.519-39-28.188-39-62.006 0-35.205 12.312-57.03 36.972-65.514 21.97-7.018 92.115-10.566 210.476-10.566 119.65 0 194.955 1.427 225.92 4.203 34.942 3.317 55.584 18.04 61.85 44.26 2.25 8.908 3.835 24.833 4.72 47.777h271c.368-22.442.589-38.83.589-49.127 0-95.475-21.527-161.676-64.58-198.657-31.847-26.683-83.858-45.386-156.032-56.183-54.7-7.944-148.4-11.915-281.099-11.915-204.024 0-333.149 4.704-387.407 14.075-60.082 10.797-104.942 33.047-134.505 66.748-39.477 44.538-59.198 121.158-59.198 229.823 0 51.555 4.017 93.278 12.09 125.129 14.338 57.649 44.822 98.407 91.451 122.276 36.309 18.741 98.861 29.538 187.622 32.353 34.058.926 108.444 4.204 223.228 9.833 111.172 5.63 184.23 8.445 219.212 8.445 50.645.926 82.678 8.213 96.168 21.787 9.843 9.832 14.783 26.915 14.783 51.286 0 35.63-7.852 58.612-23.518 68.908-11.206 7.018-34.502 11.953-69.887 14.73-18.837.963-87.84 1.658-207.011 2.12-86.954-.462-138.265-.924-153.93-1.387-31.369-.926-53.338-2.584-65.871-4.936-12.532-2.314-23.738-6.44-33.58-12.996-18.835-13.573-28.014-44.036-27.571-91.389H205.832v50.824-.347z" />
                  </svg>
                </span>
                <div class={styles.trackerContent}>
                  <span class={styles.trackerWordmarkSimkl}>
                    <span>SIMKL</span>
                    <span class={styles.trackerTm}>TM</span>
                  </span>
                  <p class={styles.trackerDesc}>
                    {st().simkl.connected
                      ? `Connected${st().simkl.username ? ` as ${st().simkl.username}` : ""}${st().simkl.plan ? ` (${st().simkl.plan!.toUpperCase()})` : ""} · Last synced ${formatSyncTimestamp(st().simkl.last_synced_ms)}`
                      : "Connect Simkl to sync lists, watched history, playback progress, and scrobbles."}
                  </p>
                  <Show when={st().simkl.rate_limited}>
                    <span class={`${styles.badge} ${styles.badgeWarn}`} style={{ width: "fit-content" }}>
                      Rate limited
                    </span>
                  </Show>
                  <Show
                    when={st().simkl.connected}
                    fallback={
                      <button
                        type="button"
                        class={styles.trackerPillBtn}
                        disabled={busy()}
                        onClick={() => void startDeviceAuth("simkl")}
                      >
                        Connect Simkl
                      </button>
                    }
                  >
                    <button
                      type="button"
                      class={styles.trackerPillBtn}
                      disabled={busy()}
                      onClick={() => void syncNow("simkl")}
                    >
                      <IconRefresh size={15} />
                      Sync Now
                    </button>
                  </Show>

                  <div class={styles.trackerFooterRow}>
                    <button
                      type="button"
                      class={styles.trackerTextLink}
                      onClick={() => openVerification("https://simkl.com")}
                    >
                      Visit Simkl
                    </button>
                    <Show when={st().simkl.connected}>
                      <button
                        type="button"
                        class={styles.trackerTextLink}
                        disabled={busy()}
                        onClick={() => void disconnect("simkl")}
                      >
                        Disconnect
                      </button>
                    </Show>
                  </div>

                  <Show when={pendingAuth()?.provider === "simkl" ? pendingAuth()!.session : null}>
                    {(sess) => (
                      <div class={styles.qrRow}>
                        <Show when={safeSvgDataUri(sess().qr_svg)}>
                          {(uri) => (
                            <div class={styles.qrFrame}>
                              <img src={uri()} alt="Simkl PIN login QR code" />
                            </div>
                          )}
                        </Show>
                        <div class={styles.panelStack} style={{ gap: "10px", flex: "1" }}>
                          <span class={styles.rowDesc}>Scan or enter this PIN on Simkl:</span>
                          <span class={styles.codeDisplay}>{sess().user_code}</span>
                          <div class={styles.btnRow}>
                            <button
                              type="button"
                              class={primitiveStyles.btnSecondary}
                              onClick={() => void copyText(sess().user_code)}
                            >
                              <IconCopy size={14} />
                              Copy PIN
                            </button>
                            <button
                              type="button"
                              class={primitiveStyles.btnSecondary}
                              onClick={() => openVerification(sess().verification_url)}
                            >
                              <IconExternalLink size={14} />
                              Open Link
                            </button>
                            <button
                              type="button"
                              class={primitiveStyles.btnSecondary}
                              onClick={() => {
                                stopPolling();
                                setPendingAuth(null);
                              }}
                            >
                              Cancel
                            </button>
                          </div>
                        </div>
                      </div>
                    )}
                  </Show>

                  <Show when={st().simkl.connected}>
                    <div class={styles.row} style={{ "border-block-end": 0, "padding-block-end": 0 }}>
                      <div class={styles.rowInfo}>
                        <span class={styles.rowLabel}>Simkl Rewatch Mode</span>
                        <span class={styles.rowDesc}>
                          {simklIsPaid()
                            ? "Track repeat series runs separately (48-hour minimum gap)."
                            : "Requires Simkl Pro or VIP plan to enable repeat run tracking."}
                        </span>
                      </div>
                      <select
                        class={styles.select}
                        aria-label="Simkl rewatch mode"
                        disabled={!simklIsPaid() && st().sync_settings.simkl_rewatch_mode === "off"}
                        value={st().sync_settings.simkl_rewatch_mode}
                        onChange={(e) =>
                          void patchPolicy({
                            simkl_rewatch_mode: e.currentTarget.value as SimklRewatchMode,
                          })
                        }
                      >
                        <option value="off">Off</option>
                        <option value="semi_automatic">Semi-automatic (ask once)</option>
                        <option value="automatic">Automatic</option>
                      </select>
                    </div>
                  </Show>
                </div>
              </section>

              {/* MDBList full-width blue gradient banner card */}
              <section class={`${styles.trackerCard} ${styles.trackerCardMdbList}`}>
                <span class={`${styles.trackerWatermark} ${styles.trackerWatermarkMdb}`} aria-hidden="true">
                  <IconBrandMdbList size={148} />
                </span>
                <div class={styles.trackerContent}>
                  <span style={{ display: "inline-flex" }}>
                    <IconBrandMdbList size={32} />
                  </span>
                  <p class={styles.trackerDesc}>
                    {st().mdblist.connected
                      ? `Connected${st().mdblist.username ? ` as ${st().mdblist.username}` : ""} · Last synced ${formatSyncTimestamp(st().mdblist.last_synced_ms)}`
                      : "Sync watched history and playback progress across devices"}
                  </p>
                  <Show
                    when={st().mdblist.connected}
                    fallback={
                      <button
                        type="button"
                        class={styles.trackerPillBtn}
                        onClick={() => props.onOpenMdbListSettings?.()}
                      >
                        Connect MDBList
                      </button>
                    }
                  >
                    <button
                      type="button"
                      class={styles.trackerPillBtn}
                      disabled={busy()}
                      onClick={() => void syncNow("mdblist")}
                    >
                      <IconRefresh size={15} />
                      Sync Now
                    </button>
                  </Show>
                  <div class={styles.trackerFooterRow}>
                    <button
                      type="button"
                      class={styles.trackerTextLink}
                      onClick={() => openVerification("https://mdblist.com")}
                    >
                      Visit MDBList
                    </button>
                  </div>
                </div>
              </section>
            </div>

            {/* Watching Policies */}
            <div class={styles.sectionBlock}>
              <div class={styles.cardHeader} style={{ "padding-inline": "16px" }}>
                <span class={styles.sectionLabel} style={{ "padding-inline": 0 }}>
                  Watching Policies
                </span>
                <button
                  type="button"
                  class={primitiveStyles.btnPrimary}
                  disabled={busy()}
                  onClick={() => void syncNow(null)}
                >
                  <IconRefresh size={14} />
                  Sync All Now
                </button>
              </div>

              <section class={`${styles.cardGrouped} nuvio-card-depth`}>
                <div class={styles.row}>
                  <div class={styles.rowInfo}>
                    <span class={styles.rowLabel}>Auto-scrobble playback</span>
                    <span class={styles.rowDesc}>
                      Send start, pause, and stop updates to connected trackers during playback
                    </span>
                  </div>
                  <div class={styles.rowControl}>
                    <SwitchControl
                      label="Auto-scrobble playback"
                      checked={st().sync_settings.auto_scrobble}
                      onToggle={() =>
                        void patchPolicy({ auto_scrobble: !st().sync_settings.auto_scrobble })
                      }
                    />
                  </div>
                </div>

                <div class={styles.row}>
                  <div class={styles.rowInfo}>
                    <span class={styles.rowLabel}>Local completion threshold</span>
                    <span class={styles.rowDesc}>
                      Default 90% marks items watched locally (minimum 90%)
                    </span>
                  </div>
                  <div class={styles.sliderWrap}>
                    <input
                      class={styles.slider}
                      type="range"
                      min={90}
                      max={100}
                      step={1}
                      aria-label="Local completion threshold"
                      value={Math.max(90, st().sync_settings.local_completion_percent)}
                      onInput={(e) => {
                        const val = Math.max(90, Number(e.currentTarget.value));
                        setStatus((prev) =>
                          prev
                            ? {
                                ...prev,
                                sync_settings: {
                                  ...prev.sync_settings,
                                  local_completion_percent: val,
                                },
                              }
                            : prev,
                        );
                      }}
                      onChange={(e) =>
                        void patchPolicy({
                          local_completion_percent: Math.max(90, Number(e.currentTarget.value)),
                        })
                      }
                    />
                    <span class={styles.monoVal}>
                      {Math.max(90, st().sync_settings.local_completion_percent)}%
                    </span>
                  </div>
                </div>

                <div class={styles.row}>
                  <div class={styles.rowInfo}>
                    <span class={styles.rowLabel}>Tracker completion threshold</span>
                    <span class={styles.rowDesc}>Default 80% marks items watched on trackers</span>
                  </div>
                  <div class={styles.sliderWrap}>
                    <input
                      class={styles.slider}
                      type="range"
                      min={80}
                      max={100}
                      step={1}
                      aria-label="Tracker completion threshold"
                      value={st().sync_settings.tracker_completion_percent}
                      onInput={(e) => {
                        const val = Number(e.currentTarget.value);
                        setStatus((prev) =>
                          prev
                            ? {
                                ...prev,
                                sync_settings: {
                                  ...prev.sync_settings,
                                  tracker_completion_percent: val,
                                },
                              }
                            : prev,
                        );
                      }}
                      onChange={(e) =>
                        void patchPolicy({
                          tracker_completion_percent: Number(e.currentTarget.value),
                        })
                      }
                    />
                    <span class={styles.monoVal}>
                      {st().sync_settings.tracker_completion_percent}%
                    </span>
                  </div>
                </div>

                <div class={styles.row}>
                  <div class={styles.rowInfo}>
                    <span class={styles.rowLabel}>Prefer furthest episode</span>
                    <span class={styles.rowDesc}>
                      Keep Continue Watching on your furthest progress when rewatching earlier episodes
                    </span>
                  </div>
                  <div class={styles.rowControl}>
                    <SwitchControl
                      label="Prefer furthest episode"
                      checked={st().sync_settings.prefer_furthest_episode}
                      onToggle={() =>
                        void patchPolicy({
                          prefer_furthest_episode: !st().sync_settings.prefer_furthest_episode,
                        })
                      }
                    />
                  </div>
                </div>
              </section>
            </div>
          </>
        )}
      </Show>
    </div>
  );
}
