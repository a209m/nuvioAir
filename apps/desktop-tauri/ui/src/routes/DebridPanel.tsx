import { createEffect, createMemo, createSignal, For, onCleanup, Show } from "solid-js";
import {
  LoadingArc,
  NuvioChip,
  NuvioDialog,
  primitiveStyles,
  showToast,
} from "../components/Primitives";
import {
  IconCheck,
  IconCloud,
  IconCopy,
  IconExternalLink,
  IconEye,
  IconEyeOff,
  IconPlay,
  IconRefresh,
  IconSearch,
  IconTrash,
} from "../core/icons";
import { ipc, normalizeError } from "../core/ipc";
import {
  formatBytes,
  librarySourcesIpc,
  safeExternalUrl,
  type CloudLibraryFileDto,
  type CloudLibraryItemDto,
  type CloudLibraryItemTypeDto,
  type DebridDeviceAuthDto,
  type DebridProviderStatusDto,
} from "../core/librarySourcesIpc";
import { router } from "../core/router";
import styles from "./DebridPanel.module.css";

export interface DebridPanelProps {
  mode?: "all" | "accounts" | "cloud";
  initialTab?: "accounts" | "cloud";
  onPlayCloudItem?: (item: CloudLibraryItemDto, file: CloudLibraryFileDto) => void;
}

const CLOUD_TYPES: readonly { value: CloudLibraryItemTypeDto; label: string }[] = [
  { value: "ALL", label: "All" },
  { value: "Torrent", label: "Torrents" },
  { value: "Usenet", label: "Usenet" },
  { value: "WebDownload", label: "Web DL" },
  { value: "File", label: "Files" },
];

export function DebridPanel(props: DebridPanelProps) {
  const effectiveMode = () => props.mode ?? "all";
  const [activeTab, setActiveTab] = createSignal<"accounts" | "cloud">(
    props.initialTab ?? (effectiveMode() === "cloud" ? "cloud" : "accounts"),
  );
  const [providers, setProviders] = createSignal<DebridProviderStatusDto[]>([]);
  const [loadingProviders, setLoadingProviders] = createSignal(true);
  const [error, setError] = createSignal<string | null>(null);
  const [busyProvider, setBusyProvider] = createSignal<string | null>(null);
  const [apiKeyInputs, setApiKeyInputs] = createSignal<Record<string, string>>({});
  const [visibleKeys, setVisibleKeys] = createSignal<Record<string, boolean>>({});
  const [deviceAuth, setDeviceAuth] = createSignal<DebridDeviceAuthDto | null>(null);

  // Cloud browser state
  const [cloudProviderId, setCloudProviderId] = createSignal<string>("torbox");
  const [cloudType, setCloudType] = createSignal<CloudLibraryItemTypeDto>("ALL");
  const [cloudQuery, setCloudQuery] = createSignal("");
  const [cloudItems, setCloudItems] = createSignal<CloudLibraryItemDto[]>([]);
  const [cloudLoading, setCloudLoading] = createSignal(false);
  const [cloudError, setCloudError] = createSignal<string | null>(null);
  const [filePickerItem, setFilePickerItem] = createSignal<CloudLibraryItemDto | null>(null);
  const [resolvingFileKey, setResolvingFileKey] = createSignal<string | null>(null);

  let providersReqSeq = 0;
  let cloudReqSeq = 0;
  let pollGen = 0;
  let pollTimer: number | undefined;
  let searchDebounce: number | undefined;
  let mounted = true;

  const stopPolling = () => {
    pollGen += 1;
    if (pollTimer != null) {
      window.clearTimeout(pollTimer);
      pollTimer = undefined;
    }
  };

  onCleanup(() => {
    mounted = false;
    stopPolling();
    if (searchDebounce != null) window.clearTimeout(searchDebounce);
  });

  // Hide Real-Debrid unless already configured (`visible_in_ui` parity)
  const visibleProviders = createMemo(() =>
    providers().filter((p) => p.visible_in_ui || p.connected || p.has_key),
  );

  const cloudCapableProviders = createMemo(() =>
    visibleProviders().filter(
      (p) => p.capabilities.includes("CloudLibrary") || p.id === "torbox" || p.id === "premiumize",
    ),
  );

  const refreshProviders = async () => {
    const seq = ++providersReqSeq;
    setLoadingProviders(true);
    setError(null);
    try {
      const list = await librarySourcesIpc.debridStatus();
      if (!mounted || seq !== providersReqSeq) return;
      setProviders(list);
      const preferred = list.find((p) => p.visible_in_ui && p.connected) ?? list.find((p) => p.visible_in_ui);
      if (preferred && !list.some((p) => p.id === cloudProviderId() && (p.visible_in_ui || p.connected))) {
        setCloudProviderId(preferred.id);
      }
    } catch (err) {
      if (!mounted || seq !== providersReqSeq) return;
      setError(normalizeError(err));
    } finally {
      if (mounted && seq === providersReqSeq) setLoadingProviders(false);
    }
  };

  const loadCloudLibrary = async (providerId: string, itemType: CloudLibraryItemTypeDto, query: string) => {
    const seq = ++cloudReqSeq;
    setCloudLoading(true);
    setCloudError(null);
    try {
      const items = await librarySourcesIpc.debridCloudLibrary(providerId, itemType, query);
      if (!mounted || seq !== cloudReqSeq) return;
      setCloudItems(items);
    } catch (err) {
      if (!mounted || seq !== cloudReqSeq) return;
      setCloudError(normalizeError(err));
    } finally {
      if (mounted && seq === cloudReqSeq) setCloudLoading(false);
    }
  };

  createEffect(() => {
    void refreshProviders();
  });

  createEffect(() => {
    const showCloud = effectiveMode() === "cloud" || activeTab() === "cloud";
    const pid = cloudProviderId();
    const type = cloudType();
    const q = cloudQuery();
    if (!showCloud || !pid) return;
    if (searchDebounce != null) window.clearTimeout(searchDebounce);
    searchDebounce = window.setTimeout(() => {
      void loadCloudLibrary(pid, type, q);
    }, 220);
  });

  const handleSaveApiKey = async (providerId: string, e: Event) => {
    e.preventDefault();
    const key = (apiKeyInputs()[providerId] ?? "").trim();
    if (!key) return;
    setBusyProvider(providerId);
    setError(null);
    try {
      const updated = await librarySourcesIpc.debridSetKey(providerId, key);
      if (!mounted) return;
      setProviders((prev) => prev.map((p) => (p.id === providerId ? updated : p)));
      // Never retain raw secret in component state after saving
      setApiKeyInputs((prev) => ({ ...prev, [providerId]: "" }));
      setVisibleKeys((prev) => ({ ...prev, [providerId]: false }));
      showToast(`${updated.display_name} connected`);
    } catch (err) {
      if (!mounted) return;
      setError(normalizeError(err));
    } finally {
      if (mounted) setBusyProvider(null);
    }
  };

  const handleDisconnect = async (provider: DebridProviderStatusDto) => {
    setBusyProvider(provider.id);
    setError(null);
    try {
      const updated = await librarySourcesIpc.debridDisconnect(provider.id);
      if (!mounted) return;
      setProviders((prev) => prev.map((p) => (p.id === provider.id ? updated : p)));
      if (deviceAuth()?.provider_id === provider.id) {
        stopPolling();
        setDeviceAuth(null);
      }
      showToast(`${provider.display_name} disconnected`);
    } catch (err) {
      if (!mounted) return;
      setError(normalizeError(err));
    } finally {
      if (mounted) setBusyProvider(null);
    }
  };

  const handleStartDeviceAuth = async (providerId: string) => {
    stopPolling();
    const gen = pollGen;
    setBusyProvider(providerId);
    setError(null);
    try {
      const auth = await librarySourcesIpc.debridDeviceStart(providerId);
      if (!mounted || gen !== pollGen) return;
      setDeviceAuth(auth);
      const intervalMs = Math.max(2000, (auth.interval_seconds || 5) * 1000);
      const scheduleNext = () => {
        if (!mounted || gen !== pollGen) return;
        pollTimer = window.setTimeout(() => {
          pollTimer = undefined;
          void runPoll();
        }, intervalMs);
      };
      const runPoll = async () => {
        if (!mounted || gen !== pollGen) return;
        try {
          const poll = await librarySourcesIpc.debridDevicePoll(auth.provider_id, auth.device_code);
          if (!mounted || gen !== pollGen) return;
          if (poll.status === "authorized" && poll.provider) {
            stopPolling();
            setDeviceAuth(null);
            setProviders((prev) => prev.map((p) => (p.id === poll.provider!.id ? poll.provider! : p)));
            showToast(`${poll.provider.display_name} linked`);
          } else if (poll.status === "expired" || poll.status === "failed" || poll.status === "unsupported") {
            stopPolling();
            setDeviceAuth(null);
            setError(poll.error_message ?? `Device authorization ${poll.status}.`);
          } else {
            scheduleNext();
          }
        } catch (err) {
          if (!mounted || gen !== pollGen) return;
          stopPolling();
          setError(normalizeError(err));
        }
      };
      scheduleNext();
    } catch (err) {
      if (!mounted || gen !== pollGen) return;
      setError(normalizeError(err));
    } finally {
      if (mounted && gen === pollGen) setBusyProvider(null);
    }
  };

  const copyCode = async (code: string) => {
    try {
      await ipc.copyClipboard(code);
      showToast("Code copied");
    } catch {
      try {
        if (!navigator.clipboard?.writeText) {
          throw new Error("Clipboard API unavailable.");
        }
        await navigator.clipboard.writeText(code);
        showToast("Code copied");
      } catch (err) {
        if (mounted) setError(normalizeError(err));
      }
    }
  };

  const openVerificationUrl = async (url: string) => {
    const safe = safeExternalUrl(url);
    if (!safe) {
      setError("Blocked unsafe verification URL.");
      return;
    }
    try {
      await ipc.openExternalUrl(safe);
    } catch {
      window.open(safe, "_blank", "noopener,noreferrer");
    }
  };

  const fileKeyOf = (item: CloudLibraryItemDto, file: CloudLibraryFileDto) =>
    `${item.provider_id}:${item.id}:${file.id ?? file.name}`;

  const launchCloudFile = async (
    item: CloudLibraryItemDto,
    file: CloudLibraryFileDto,
  ): Promise<boolean> => {
    let resolvedFile = file;
    if (!file.playback_url?.trim()) {
      if (!file.id) {
        setCloudError("No playable link available for this file.");
        return false;
      }
      const key = fileKeyOf(item, file);
      if (resolvingFileKey() === key) return false;
      setResolvingFileKey(key);
      setCloudError(null);
      try {
        const res = await librarySourcesIpc.debridCloudResolveFile(
          item.provider_id,
          item.id,
          file.id,
          item.item_type,
        );
        if (!mounted) return false;
        if (!res.ok || !res.url) {
          setCloudError(res.error_message ?? `Cloud file resolve failed (${res.status}).`);
          return false;
        }
        const safe = safeExternalUrl(res.url);
        if (!safe) {
          setCloudError("Blocked unsafe resolved playback URL.");
          return false;
        }
        resolvedFile = { ...file, playback_url: safe };
      } catch (err) {
        if (!mounted) return false;
        setCloudError(normalizeError(err));
        return false;
      } finally {
        if (mounted && resolvingFileKey() === key) setResolvingFileKey(null);
      }
    }
    if (props.onPlayCloudItem) {
      props.onPlayCloudItem(item, resolvedFile);
      return true;
    }
    const safe = safeExternalUrl(resolvedFile.playback_url);
    if (!safe) {
      showToast("No playable link available for this file.");
      return false;
    }
    router.push({
      name: "Player",
      launchId: Date.now(),
      title: resolvedFile.name || item.name,
      path: safe,
    });
    return true;
  };

  const handleCloudItemClick = (item: CloudLibraryItemDto) => {
    const playable = item.files.filter((f) => f.playable);
    if (playable.length === 1) {
      void launchCloudFile(item, playable[0]!);
    } else if (playable.length > 1) {
      setFilePickerItem(item);
    } else {
      showToast("No playable video files found in this item.");
    }
  };

  return (
    <section class={styles.panel} data-focus-group="debrid_panel">
      <Show when={effectiveMode() === "all"}>
        <div class={styles.tabBar} role="tablist" aria-label="Debrid sections">
          <NuvioChip
            focusId="debrid-tab-accounts"
            active={activeTab() === "accounts"}
            onClick={() => setActiveTab("accounts")}
          >
            Accounts
          </NuvioChip>
          <NuvioChip
            focusId="debrid-tab-cloud"
            active={activeTab() === "cloud"}
            onClick={() => setActiveTab("cloud")}
          >
            <IconCloud size={15} />
            <span>Cloud Library</span>
          </NuvioChip>
        </div>
      </Show>

      <Show when={error()}>
        {(msg) => <div class={styles.errorBox} role="alert">{msg()}</div>}
      </Show>

      <Show when={effectiveMode() === "accounts" || (effectiveMode() === "all" && activeTab() === "accounts")}>
        <Show
          when={!loadingProviders()}
          fallback={<LoadingArc size={26} />}
        >
          <div class={styles.providerGrid}>
            <For each={visibleProviders()}>
              {(provider) => {
                const isBusy = () => busyProvider() === provider.id;
                const isKeyVisible = () => Boolean(visibleKeys()[provider.id]);
                const activeAuth = () =>
                  deviceAuth()?.provider_id === provider.id ? deviceAuth() : null;

                return (
                  <article
                    class={`${styles.providerCard} nuvio-card-depth ${
                      provider.connected ? styles.providerCardConnected : ""
                    }`}
                  >
                    <div class={styles.providerHeader}>
                      <div class={styles.providerIdentity}>
                        <div class={styles.providerMonogram}>{provider.short_name}</div>
                        <div style={{ "min-width": 0 }}>
                          <h3 class="type-title-medium">{provider.display_name}</h3>
                          <Show when={provider.account_label}>
                            <span class="nuvio-body-sm" style={{ color: "var(--text-muted)" }}>
                              {provider.account_label}
                            </span>
                          </Show>
                        </div>
                      </div>
                      <span
                        class={`${styles.statusPill} ${
                          provider.connected ? styles.statusPillActive : ""
                        }`}
                      >
                        <Show when={provider.connected}>
                          <IconCheck size={13} />
                        </Show>
                        <span>{provider.connected ? "Connected" : "Not linked"}</span>
                      </span>
                    </div>

                    <div class={styles.capsList}>
                      <For each={provider.capabilities}>
                        {(cap) => <span class={styles.capTag}>{cap}</span>}
                      </For>
                    </div>

                    <Show when={provider.has_key}>
                      <div class={styles.hintRow}>
                        <span>
                          API key saved: <strong class="type-mono">{provider.secret_hint ?? "••••"}</strong>
                        </span>
                        <button
                          type="button"
                          class={primitiveStyles.btnDanger}
                          data-focus-id={`debrid-disconnect-${provider.id}`}
                          disabled={isBusy()}
                          onClick={() => void handleDisconnect(provider)}
                        >
                          <IconTrash size={15} />
                          <span>Disconnect</span>
                        </button>
                      </div>
                    </Show>

                    <Show when={activeAuth()}>
                      {(auth) => (
                        <div class={styles.deviceBox}>
                          <span class="nuvio-label-sm" style={{ color: "var(--text-secondary)" }}>
                            Open {auth().friendly_verification_url} and enter code:
                          </span>
                          <div class={styles.codeRow}>
                            <span class={styles.deviceCode}>{auth().user_code}</span>
                            <div class={styles.actionRow}>
                              <button
                                type="button"
                                class={primitiveStyles.btnSecondary}
                                onClick={() => void copyCode(auth().user_code)}
                              >
                                <IconCopy size={15} />
                                <span>Copy</span>
                              </button>
                              <button
                                type="button"
                                class={primitiveStyles.btnPrimary}
                                onClick={() => void openVerificationUrl(auth().verification_url)}
                              >
                                <IconExternalLink size={15} />
                                <span>Open Link</span>
                              </button>
                            </div>
                          </div>
                          <div class={styles.actionRow}>
                            <LoadingArc size={16} />
                            <span class="nuvio-body-sm" style={{ color: "var(--text-muted)" }}>
                              Waiting for authorization…
                            </span>
                            <button
                              type="button"
                              class={primitiveStyles.btnSecondary}
                              onClick={() => {
                                stopPolling();
                                setDeviceAuth(null);
                              }}
                            >
                              Cancel
                            </button>
                          </div>
                        </div>
                      )}
                    </Show>

                    <Show when={provider.auth_method === "DeviceCode" && !activeAuth()}>
                      <div class={styles.actionRow}>
                        <button
                          type="button"
                          class={primitiveStyles.btnPrimary}
                          data-focus-id={`debrid-link-${provider.id}`}
                          disabled={isBusy()}
                          onClick={() => void handleStartDeviceAuth(provider.id)}
                        >
                          <IconExternalLink size={15} />
                          <span>{provider.connected ? "Re-link via code" : "Link with device code"}</span>
                        </button>
                      </div>
                    </Show>

                    <form
                      class={styles.keyForm}
                      onSubmit={(e) => void handleSaveApiKey(provider.id, e)}
                    >
                      <div class={styles.secretWrap}>
                        <input
                          type={isKeyVisible() ? "text" : "password"}
                          autocomplete="off"
                          class={`${styles.input} ${styles.secretInput}`}
                          aria-label={`${provider.display_name} API key`}
                          placeholder={
                            provider.has_key
                              ? `Saved (${provider.secret_hint ?? "••••"}) — enter to replace`
                              : `Paste ${provider.display_name} API key`
                          }
                          value={apiKeyInputs()[provider.id] ?? ""}
                          onInput={(e) =>
                            setApiKeyInputs((prev) => ({
                              ...prev,
                              [provider.id]: e.currentTarget.value,
                            }))
                          }
                        />
                        <button
                          type="button"
                          class={styles.secretEyeBtn}
                          aria-label={isKeyVisible() ? `Hide ${provider.display_name} API key` : `Show ${provider.display_name} API key`}
                          onClick={() =>
                            setVisibleKeys((prev) => ({
                              ...prev,
                              [provider.id]: !prev[provider.id],
                            }))
                          }
                        >
                          <Show when={isKeyVisible()} fallback={<IconEye size={16} />}>
                            <IconEyeOff size={16} />
                          </Show>
                        </button>
                      </div>
                      <button
                        type="submit"
                        class={primitiveStyles.btnSecondary}
                        data-focus-id={`debrid-save-key-${provider.id}`}
                        disabled={isBusy() || !(apiKeyInputs()[provider.id] ?? "").trim()}
                      >
                        Save key
                      </button>
                    </form>
                  </article>
                );
              }}
            </For>
          </div>
        </Show>
      </Show>

      <Show when={effectiveMode() === "cloud" || (effectiveMode() === "all" && activeTab() === "cloud")}>
        <div class={styles.cloudControls}>
          <select
            class={styles.select}
            aria-label="Cloud provider"
            value={cloudProviderId()}
            onChange={(e) => setCloudProviderId(e.currentTarget.value)}
          >
            <For each={cloudCapableProviders()}>
              {(p) => <option value={p.id}>{p.display_name}</option>}
            </For>
          </select>

          <div class={styles.tabBar} role="group" aria-label="Cloud item type">
            <For each={CLOUD_TYPES}>
              {(t) => (
                <NuvioChip
                  focusId={`cloud-type-${t.value.toLowerCase()}`}
                  active={cloudType() === t.value}
                  onClick={() => setCloudType(t.value)}
                >
                  {t.label}
                </NuvioChip>
              )}
            </For>
          </div>

          <div style={{ position: "relative", flex: "1 1 200px", display: "flex", "align-items": "center" }}>
            <input
              type="search"
              class={styles.input}
              aria-label="Search cloud library"
              placeholder="Search torrents, usenet, folders…"
              value={cloudQuery()}
              onInput={(e) => setCloudQuery(e.currentTarget.value)}
            />
          </div>

          <button
            type="button"
            class={primitiveStyles.btnSecondary}
            data-focus-id="cloud-refresh"
            disabled={cloudLoading()}
            onClick={() => void loadCloudLibrary(cloudProviderId(), cloudType(), cloudQuery())}
          >
            <IconRefresh size={16} />
            <span>Refresh</span>
          </button>
        </div>

        <Show when={cloudError()}>
          {(msg) => <div class={styles.errorBox} role="alert">{msg()}</div>}
        </Show>

        <Show
          when={!cloudLoading()}
          fallback={<LoadingArc size={26} />}
        >
          <Show
            when={cloudItems().length > 0}
            fallback={
              <div class={styles.emptyState}>
                <IconSearch size={20} />
                <span class="type-title-medium">No cloud items found</span>
                <span class="nuvio-body-sm">
                  Link Torbox or Premiumize, or adjust the type filter and search query.
                </span>
              </div>
            }
          >
            <div class={`${styles.cloudList} nuvio-card-depth`}>
              <For each={cloudItems()}>
                {(item) => {
                  const playableCount = () => item.files.filter((f) => f.playable).length;
                  const isResolvingRow = () => {
                    const key = resolvingFileKey();
                    return key != null && key.startsWith(`${item.provider_id}:${item.id}:`);
                  };
                  return (
                    <button
                      type="button"
                      class={styles.cloudRow}
                      data-focus-id={`cloud-item-${item.id}`}
                      disabled={isResolvingRow()}
                      onClick={() => handleCloudItemClick(item)}
                    >
                      <div class={styles.cloudMeta}>
                        <span class={styles.cloudTitle}>{item.name}</span>
                        <div class={styles.cloudSub}>
                          <span class={styles.typeBadge}>{item.item_type}</span>
                          <span>{item.provider_name}</span>
                          <Show when={item.size_bytes}>
                            <span>{formatBytes(item.size_bytes)}</span>
                          </Show>
                          <Show when={item.status}>
                            <span>{item.status}</span>
                          </Show>
                          <span>
                            {playableCount()} playable {playableCount() === 1 ? "file" : "files"}
                          </span>
                        </div>
                        <Show
                          when={
                            item.progress_fraction != null &&
                            item.progress_fraction >= 0 &&
                            item.progress_fraction < 1
                          }
                        >
                          <div class={styles.progressTrack}>
                            <div
                              class={styles.progressFill}
                              style={{ width: `${Math.round((item.progress_fraction ?? 0) * 100)}%` }}
                            />
                          </div>
                        </Show>
                      </div>
                      <Show when={!isResolvingRow()} fallback={<LoadingArc size={18} />}>
                        <span class={styles.playIconMirror}>
                          <IconPlay size={18} />
                        </span>
                      </Show>
                    </button>
                  );
                }}
              </For>
            </div>
          </Show>
        </Show>
      </Show>

      <NuvioDialog
        open={filePickerItem() != null}
        title={filePickerItem()?.name ?? "Choose file"}
        onClose={() => setFilePickerItem(null)}
      >
        <div class={styles.fileList}>
          <For each={filePickerItem()?.files ?? []}>
            {(file) => {
              const isResolvingFile = () => {
                const item = filePickerItem();
                return item != null && resolvingFileKey() === fileKeyOf(item, file);
              };
              return (
                <button
                  type="button"
                  class={styles.fileBtn}
                  disabled={!file.playable || resolvingFileKey() != null}
                  onClick={() => {
                    const item = filePickerItem();
                    if (!item) return;
                    void launchCloudFile(item, file).then((launched) => {
                      if (launched && mounted && filePickerItem()?.id === item.id) {
                        setFilePickerItem(null);
                      }
                    });
                  }}
                >
                  <span style={{ "min-width": 0, "overflow-wrap": "anywhere" }}>{file.name}</span>
                  <Show
                    when={!isResolvingFile()}
                    fallback={<LoadingArc size={16} />}
                  >
                    <span class="nuvio-label-sm" style={{ color: "var(--text-muted)", "flex-shrink": 0 }}>
                      {formatBytes(file.size_bytes) || (file.playable ? "Play" : "Not video")}
                    </span>
                  </Show>
                </button>
              );
            }}
          </For>
        </div>
      </NuvioDialog>
    </section>
  );
}
