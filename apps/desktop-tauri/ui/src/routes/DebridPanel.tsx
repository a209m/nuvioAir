import { batch, createEffect, createMemo, createSignal, createUniqueId, For, onCleanup, Show } from "solid-js";
import {
  LoadingArc,
  NuvioChip,
  NuvioDialog,
  primitiveStyles,
  showToast,
  Switch,
} from "../components/Primitives";
import panelStyles from "../components/settings/SettingsPanels.module.css";
import {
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
  active?: boolean;
  onPlayCloudItem?: (item: CloudLibraryItemDto, file: CloudLibraryFileDto) => void;
}

const CLOUD_TYPES: readonly { value: CloudLibraryItemTypeDto; label: string }[] = [
  { value: "ALL", label: "All" },
  { value: "Torrent", label: "Torrents" },
  { value: "Usenet", label: "Usenet" },
  { value: "WebDownload", label: "Web DL" },
  { value: "File", label: "Files" },
];

const PREF_CLOUD_LIBRARY_KEY = "nuvio_debrid_cloud_library_enabled";
const PREF_RESOLVE_LINKS_KEY = "nuvio_debrid_resolve_playable_links";
const PREF_NAME_TEMPLATE_KEY = "nuvio_debrid_name_template";
const PREF_DESC_TEMPLATE_KEY = "nuvio_debrid_description_template";

function readBoolPref(key: string, fallback: boolean): boolean {
  try {
    if (typeof localStorage === "undefined") return fallback;
    const raw = localStorage.getItem(key);
    if (raw === null) return fallback;
    return raw === "true";
  } catch {
    return fallback;
  }
}

function readStrPref(key: string, fallback: string): string {
  try {
    if (typeof localStorage === "undefined") return fallback;
    const raw = localStorage.getItem(key);
    return raw === null ? fallback : raw;
  } catch {
    return fallback;
  }
}

function writePref(key: string, value: string): void {
  try {
    if (typeof localStorage !== "undefined") {
      localStorage.setItem(key, value);
    }
  } catch {
    // Ignore storage quota or sandbox errors.
  }
}

// Module-level reactive signals shared between Settings (`mode="accounts"`) and Library (`mode="cloud"`).
const [debridCloudLibraryEnabled, setDebridCloudLibraryEnabledRaw] = createSignal(
  readBoolPref(PREF_CLOUD_LIBRARY_KEY, true),
);
const [debridResolvePlayableLinks, setDebridResolvePlayableLinksRaw] = createSignal(
  readBoolPref(PREF_RESOLVE_LINKS_KEY, false),
);
const [debridNameTemplate, setDebridNameTemplateRaw] = createSignal(
  readStrPref(PREF_NAME_TEMPLATE_KEY, ""),
);
const [debridDescriptionTemplate, setDebridDescriptionTemplateRaw] = createSignal(
  readStrPref(PREF_DESC_TEMPLATE_KEY, ""),
);

function setDebridCloudLibraryEnabled(next: boolean): void {
  setDebridCloudLibraryEnabledRaw(next);
  writePref(PREF_CLOUD_LIBRARY_KEY, String(next));
}

function setDebridResolvePlayableLinks(next: boolean): void {
  setDebridResolvePlayableLinksRaw(next);
  writePref(PREF_RESOLVE_LINKS_KEY, String(next));
}

function setDebridNameTemplate(next: string): void {
  setDebridNameTemplateRaw(next);
  writePref(PREF_NAME_TEMPLATE_KEY, next);
}

function setDebridDescriptionTemplate(next: string): void {
  setDebridDescriptionTemplateRaw(next);
  writePref(PREF_DESC_TEMPLATE_KEY, next);
}

type TemplateEditorKind = "name" | "description";

export function DebridPanel(props: DebridPanelProps) {
  const uid = createUniqueId();
  const cloudLibLabelId = `${uid}-cloud-lib-label`;
  const resolveLinksLabelId = `${uid}-resolve-links-label`;
  const effectiveMode = () => props.mode ?? "all";
  const [activeTab, setActiveTab] = createSignal<"accounts" | "cloud">(
    props.initialTab ?? (effectiveMode() === "cloud" ? "cloud" : "accounts"),
  );
  const [providers, setProviders] = createSignal<DebridProviderStatusDto[]>([]);
  const [providersLoaded, setProvidersLoaded] = createSignal(false);
  const [providersError, setProvidersError] = createSignal(false);
  const [loadingProviders, setLoadingProviders] = createSignal(true);
  const [error, setError] = createSignal<string | null>(null);
  const [dialogError, setDialogError] = createSignal<string | null>(null);
  const [busyProvider, setBusyProvider] = createSignal<string | null>(null);
  const [activeProviderId, setActiveProviderId] = createSignal<string | null>(null);
  const [dialogKeyDraft, setDialogKeyDraft] = createSignal("");
  const [dialogKeyVisible, setDialogKeyVisible] = createSignal(false);
  const [deviceAuth, setDeviceAuth] = createSignal<DebridDeviceAuthDto | null>(null);
  const [templateEditor, setTemplateEditor] = createSignal<TemplateEditorKind | null>(null);
  const [templateDraft, setTemplateDraft] = createSignal("");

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
  let busySeq = 0;
  let pollGen = 0;
  let pollTimer: number | undefined;
  let searchDebounce: number | undefined;
  let lastCloudProviderId = "";
  let lastProviderTriggerEl: HTMLElement | null = null;
  let lastTemplateTriggerEl: HTMLElement | null = null;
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

  const hasAnyConnected = createMemo(() => visibleProviders().some((p) => p.connected));

  const activeProvider = createMemo(() => {
    const id = activeProviderId();
    if (!id) return null;
    return visibleProviders().find((p) => p.id === id) ?? null;
  });

  const cloudCapableProviders = createMemo(() =>
    visibleProviders().filter(
      (p) => p.capabilities.includes("CloudLibrary") || p.id === "torbox" || p.id === "premiumize",
    ),
  );

  const connectedCloudProviders = createMemo(() =>
    cloudCapableProviders().filter((p) => p.connected),
  );

  const openProviderDialog = (providerId: string, triggerEl?: HTMLElement | null) => {
    lastProviderTriggerEl = triggerEl ?? null;
    stopPolling();
    batch(() => {
      setDeviceAuth(null);
      setDialogError(null);
      setDialogKeyDraft("");
      setDialogKeyVisible(false);
      setActiveProviderId(providerId);
    });
  };

  const closeProviderDialog = () => {
    stopPolling();
    const trigger = lastProviderTriggerEl;
    lastProviderTriggerEl = null;
    batch(() => {
      setDeviceAuth(null);
      setDialogError(null);
      setDialogKeyDraft("");
      setDialogKeyVisible(false);
      setActiveProviderId(null);
    });
    trigger?.focus();
  };

  const openTemplateDialog = (kind: TemplateEditorKind, triggerEl?: HTMLElement | null) => {
    lastTemplateTriggerEl = triggerEl ?? null;
    batch(() => {
      setTemplateDraft(kind === "name" ? debridNameTemplate() : debridDescriptionTemplate());
      setTemplateEditor(kind);
    });
  };

  const closeTemplateDialog = () => {
    const trigger = lastTemplateTriggerEl;
    lastTemplateTriggerEl = null;
    batch(() => {
      setTemplateEditor(null);
      setTemplateDraft("");
    });
    trigger?.focus();
  };

  const saveTemplateDialog = (e: Event) => {
    e.preventDefault();
    const kind = templateEditor();
    if (!kind) return;
    const value = templateDraft().trim();
    if (kind === "name") {
      setDebridNameTemplate(value);
    } else {
      setDebridDescriptionTemplate(value);
    }
    showToast("Template saved");
    closeTemplateDialog();
  };

  const refreshProviders = async (silent = false) => {
    const seq = ++providersReqSeq;
    if (!silent) {
      setLoadingProviders(true);
      setError(null);
    }
    try {
      const list = await librarySourcesIpc.debridStatus();
      if (!mounted || seq !== providersReqSeq) return;
      batch(() => {
        setProviders(list);
        setProvidersLoaded(true);
        setProvidersError(false);
        const preferred = list.find(
          (p) =>
            p.connected &&
            (p.capabilities.includes("CloudLibrary") || p.id === "torbox" || p.id === "premiumize"),
        );
        if (preferred && !list.some((p) => p.id === cloudProviderId() && p.connected)) {
          setCloudProviderId(preferred.id);
        }
      });
    } catch (err) {
      if (!mounted || seq !== providersReqSeq) return;
      batch(() => {
        setProvidersLoaded(true);
        if (!silent || providers().length === 0) {
          setProvidersError(true);
          setError(normalizeError(err));
        }
      });
    } finally {
      if (mounted && seq === providersReqSeq && !silent) setLoadingProviders(false);
    }
  };

  const loadCloudLibrary = async (providerId: string, itemType: CloudLibraryItemTypeDto, query: string) => {
    if (searchDebounce != null) {
      window.clearTimeout(searchDebounce);
      searchDebounce = undefined;
    }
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
    void refreshProviders(false);
  });

  let wasActive = props.active ?? true;
  let didInitActive = false;
  createEffect(() => {
    const isActive = props.active ?? true;
    const entered = isActive && !wasActive;
    wasActive = isActive;
    if (!didInitActive) {
      didInitActive = true;
      return;
    }
    if (entered) {
      void refreshProviders(true);
    }
  });

  createEffect(() => {
    if (activeProviderId() !== null && activeProvider() === null) {
      closeProviderDialog();
    }
  });

  createEffect(() => {
    const showCloud = effectiveMode() === "cloud" || activeTab() === "cloud";
    const loaded = providersLoaded();
    const connected = connectedCloudProviders();
    const cloudEnabled = debridCloudLibraryEnabled();
    const pid = cloudProviderId();
    const type = cloudType();
    const q = cloudQuery();
    if (!showCloud || !loaded) return;
    if (connected.length === 0 || !cloudEnabled) {
      if (searchDebounce != null) {
        window.clearTimeout(searchDebounce);
        searchDebounce = undefined;
      }
      cloudReqSeq += 1;
      lastCloudProviderId = "";
      batch(() => {
        setCloudError(null);
        setCloudItems([]);
        setCloudLoading(false);
      });
      return;
    }
    if (!connected.some((p) => p.id === pid)) {
      setCloudProviderId(connected[0]!.id);
      return;
    }
    if (!lastCloudProviderId || lastCloudProviderId !== pid) {
      cloudReqSeq += 1;
      batch(() => {
        setCloudError(null);
        setCloudItems([]);
        setCloudLoading(true);
      });
    }
    lastCloudProviderId = pid;
    if (searchDebounce != null) window.clearTimeout(searchDebounce);
    searchDebounce = window.setTimeout(() => {
      searchDebounce = undefined;
      void loadCloudLibrary(pid, type, q);
    }, 220);
    onCleanup(() => {
      if (searchDebounce != null) {
        window.clearTimeout(searchDebounce);
        searchDebounce = undefined;
      }
    });
  });

  const handleSaveApiKey = async (providerId: string, e: Event) => {
    e.preventDefault();
    const key = dialogKeyDraft().trim();
    if (!key) return;
    const bSeq = ++busySeq;
    setBusyProvider(providerId);
    setDialogError(null);
    setError(null);
    try {
      const updated = await librarySourcesIpc.debridSetKey(providerId, key);
      if (!mounted) return;
      setProviders((prev) => prev.map((p) => (p.id === providerId ? updated : p)));
      // Never retain raw secret in component state after saving, and avoid wiping another provider's draft.
      if (activeProviderId() === providerId) {
        setDialogKeyDraft("");
        setDialogKeyVisible(false);
      }
      showToast(`${updated.display_name} connected`);
    } catch (err) {
      if (!mounted) return;
      setDialogError(normalizeError(err));
    } finally {
      if (mounted && bSeq === busySeq) setBusyProvider(null);
    }
  };

  const handleDisconnect = async (provider: DebridProviderStatusDto) => {
    const bSeq = ++busySeq;
    setBusyProvider(provider.id);
    setDialogError(null);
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
      setDialogError(normalizeError(err));
    } finally {
      if (mounted && bSeq === busySeq) setBusyProvider(null);
    }
  };

  const handleStartDeviceAuth = async (providerId: string) => {
    stopPolling();
    const gen = pollGen;
    const bSeq = ++busySeq;
    setBusyProvider(providerId);
    setDialogError(null);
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
            setDialogError(poll.error_message ?? `Device authorization ${poll.status}.`);
          } else {
            scheduleNext();
          }
        } catch (err) {
          if (!mounted || gen !== pollGen) return;
          stopPolling();
          setDialogError(normalizeError(err));
        }
      };
      scheduleNext();
    } catch (err) {
      if (!mounted || gen !== pollGen) return;
      setDialogError(normalizeError(err));
    } finally {
      if (mounted && bSeq === busySeq) setBusyProvider(null);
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
        if (mounted) setDialogError(normalizeError(err));
      }
    }
  };

  const openVerificationUrl = async (url: string) => {
    const safe = safeExternalUrl(url);
    if (!safe) {
      setDialogError("Blocked unsafe verification URL.");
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
          fallback={
            <div style={{ display: "flex", "justify-content": "center", padding: "32px" }}>
              <LoadingArc size={26} />
            </div>
          }
        >
          <div class={panelStyles.panelStack}>
            {/* Section 1: CONNECTED SERVICES */}
            <div class={panelStyles.sectionBlock}>
              <span class={panelStyles.sectionLabel}>CONNECTED SERVICES</span>
              <section class={panelStyles.cardGrouped}>
                <div class={`${panelStyles.row} ${styles.noticeRow}`}>
                  These integrations are experimental and may be kept, changed, or removed later.
                </div>

                <div
                  class={`${panelStyles.row} ${panelStyles.switchRow} ${
                    !hasAnyConnected() ? styles.rowDisabled : ""
                  }`}
                >
                  <div class={panelStyles.rowInfo}>
                    <span id={cloudLibLabelId} class={panelStyles.rowLabel}>
                      Cloud library
                    </span>
                    <span class={panelStyles.rowDesc}>
                      Browse and play files already in your connected accounts.
                    </span>
                  </div>
                  <div class={panelStyles.rowControl}>
                    <Switch
                      checked={hasAnyConnected() && debridCloudLibraryEnabled()}
                      disabled={!hasAnyConnected()}
                      ariaLabelledBy={cloudLibLabelId}
                      focusId="debrid-cloud-library-toggle"
                      onChange={setDebridCloudLibraryEnabled}
                    />
                  </div>
                </div>

                <div
                  class={`${panelStyles.row} ${panelStyles.switchRow} ${
                    !hasAnyConnected() ? styles.rowDisabled : ""
                  }`}
                >
                  <div class={panelStyles.rowInfo}>
                    <span id={resolveLinksLabelId} class={panelStyles.rowLabel}>
                      Resolve playable links
                    </span>
                    <span class={panelStyles.rowDesc}>
                      Ask a connected service for playable links when a result needs it. This may add the item to that service.
                    </span>
                  </div>
                  <div class={panelStyles.rowControl}>
                    <Switch
                      checked={hasAnyConnected() && debridResolvePlayableLinks()}
                      disabled={!hasAnyConnected()}
                      ariaLabelledBy={resolveLinksLabelId}
                      focusId="debrid-resolve-links-toggle"
                      onChange={setDebridResolvePlayableLinks}
                    />
                  </div>
                </div>

                <Show when={!hasAnyConnected()}>
                  <div class={`${panelStyles.row} ${styles.noticeRow}`}>
                    Connect an account first.
                  </div>
                </Show>
              </section>
            </div>

            {/* Section 2: ACCOUNTS */}
            <div class={panelStyles.sectionBlock}>
              <span class={panelStyles.sectionLabel}>ACCOUNTS</span>
              <section class={panelStyles.cardGrouped}>
                <For each={visibleProviders()}>
                  {(provider) => (
                    <button
                      type="button"
                      class={`${panelStyles.row} ${styles.actionRowBtn}`}
                      data-focus-id={`debrid-account-${provider.id}`}
                      onClick={(e) => openProviderDialog(provider.id, e.currentTarget)}
                    >
                      <div class={panelStyles.rowInfo}>
                        <span class={panelStyles.rowLabel}>{provider.display_name}</span>
                        <span class={panelStyles.rowDesc}>
                          {provider.connected
                            ? provider.account_label?.trim() ||
                              (provider.secret_hint
                                ? `Connected · ${provider.secret_hint}`
                                : "Connected")
                            : `Link your ${provider.display_name} account in the browser.`}
                        </span>
                      </div>
                      <div class={panelStyles.rowControl}>
                        <span class={styles.rowValueText}>
                          {provider.connected ? "Connected" : "Not set"}
                        </span>
                      </div>
                    </button>
                  )}
                </For>
              </section>
            </div>

            {/* Section 3: FORMATTING */}
            <div class={panelStyles.sectionBlock}>
              <span class={panelStyles.sectionLabel}>FORMATTING</span>
              <section class={panelStyles.cardGrouped}>
                <button
                  type="button"
                  class={`${panelStyles.row} ${styles.actionRowBtn}`}
                  data-focus-id="debrid-name-template"
                  onClick={(e) => openTemplateDialog("name", e.currentTarget)}
                >
                  <div class={panelStyles.rowInfo}>
                    <span class={panelStyles.rowLabel}>Name template</span>
                    <span class={panelStyles.rowDesc}>
                      Controls how result names appear. Leave blank to use the original result name.
                    </span>
                  </div>
                  <div class={panelStyles.rowControl}>
                    <span class={styles.rowValueText}>
                      {debridNameTemplate().trim() ? "Custom format" : "Default format"}
                    </span>
                  </div>
                </button>

                <button
                  type="button"
                  class={`${panelStyles.row} ${styles.actionRowBtn}`}
                  data-focus-id="debrid-desc-template"
                  onClick={(e) => openTemplateDialog("description", e.currentTarget)}
                >
                  <div class={panelStyles.rowInfo}>
                    <span class={panelStyles.rowLabel}>Description template</span>
                    <span class={panelStyles.rowDesc}>
                      Controls the metadata shown under each result. Leave blank to use the original result details.
                    </span>
                  </div>
                  <div class={panelStyles.rowControl}>
                    <span class={styles.rowValueText}>
                      {debridDescriptionTemplate().trim() ? "Custom format" : "Original format"}
                    </span>
                  </div>
                </button>
              </section>
            </div>
          </div>
        </Show>
      </Show>

      <Show when={effectiveMode() === "cloud" || (effectiveMode() === "all" && activeTab() === "cloud")}>
        <Show when={providersLoaded()} fallback={<LoadingArc size={26} />}>
          <Show
            when={!providersError() || providers().length > 0}
            fallback={
              <div class={styles.cloudDisconnectedCard}>
                <h2 class={styles.cloudDisconnectedTitle}>Could not check cloud accounts</h2>
                <p class={styles.cloudDisconnectedBody}>
                  Retry loading your connected services status before opening your cloud library.
                </p>
                <button
                  type="button"
                  class={styles.cloudConnectBtn}
                  onClick={() => void refreshProviders(false)}
                >
                  Retry
                </button>
              </div>
            }
          >
          <Show
            when={connectedCloudProviders().length > 0}
            fallback={
              <div class={styles.cloudDisconnectedCard}>
                <h2 class={styles.cloudDisconnectedTitle}>No cloud account connected</h2>
                <p class={styles.cloudDisconnectedBody}>
                  Connect an account in Connected Services settings to browse playable files from your cloud library.
                </p>
                <button
                  type="button"
                  class={styles.cloudConnectBtn}
                  data-focus-id="cloud-connect-account"
                  onClick={() =>
                    router.push({
                      name: "SettingsDestination",
                      preferredTabName: "Settings",
                      destination: "page",
                      pageName: "debrid",
                      title: "Connected Services",
                    })
                  }
                >
                  Connect account
                </button>
              </div>
            }
          >
          <Show
            when={debridCloudLibraryEnabled()}
            fallback={
              <div class={styles.cloudDisconnectedCard}>
                <h2 class={styles.cloudDisconnectedTitle}>Cloud library is off</h2>
                <p class={styles.cloudDisconnectedBody}>
                  Enable Cloud library in Connected Services settings to browse playable files from your connected accounts.
                </p>
                <button
                  type="button"
                  class={styles.cloudConnectBtn}
                  data-focus-id="cloud-open-settings"
                  onClick={() =>
                    router.push({
                      name: "SettingsDestination",
                      preferredTabName: "Settings",
                      destination: "page",
                      pageName: "debrid",
                      title: "Connected Services",
                    })
                  }
                >
                  Open Connected Services
                </button>
              </div>
            }
          >
            <div class={styles.cloudControls}>
              <select
                class={styles.select}
                aria-label="Cloud provider"
                value={cloudProviderId()}
                onChange={(e) => setCloudProviderId(e.currentTarget.value)}
              >
                <For each={connectedCloudProviders()}>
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
                      Adjust the type filter or search query, or refresh your cloud account.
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
          </Show>
          </Show>
        </Show>
      </Show>

      {/* Provider Link / Manage Dialog */}
      <NuvioDialog
        open={activeProvider() != null}
        title={activeProvider()?.display_name ?? "Connect account"}
        onClose={closeProviderDialog}
        actions={
          <button
            type="button"
            class={primitiveStyles.btnSecondary}
            onClick={closeProviderDialog}
          >
            Close
          </button>
        }
      >
        <Show when={activeProvider()}>
          {(provider) => {
            const isBusy = () => busyProvider() === provider().id;
            const activeAuth = () =>
              deviceAuth()?.provider_id === provider().id ? deviceAuth() : null;
            return (
              <div class={styles.dialogStack}>
                <Show when={dialogError()}>
                  {(msg) => (
                    <div class={styles.errorBox} role="alert">
                      {msg()}
                    </div>
                  )}
                </Show>

                <Show when={provider().has_key || provider().connected}>
                  <div class={styles.hintRow}>
                    <span>
                      {provider().has_key
                        ? "API key saved: "
                        : "Account connected"}
                      <Show when={provider().has_key}>
                        <strong class="type-mono">{provider().secret_hint ?? "••••"}</strong>
                      </Show>
                    </span>
                    <button
                      type="button"
                      class={primitiveStyles.btnDanger}
                      data-focus-id={`debrid-disconnect-${provider().id}`}
                      disabled={isBusy()}
                      onClick={() => void handleDisconnect(provider())}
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

                <Show when={provider().auth_method === "DeviceCode" && !activeAuth()}>
                  <div class={styles.actionRow}>
                    <button
                      type="button"
                      class={primitiveStyles.btnPrimary}
                      data-focus-id={`debrid-link-${provider().id}`}
                      disabled={isBusy()}
                      onClick={() => void handleStartDeviceAuth(provider().id)}
                    >
                      <IconExternalLink size={15} />
                      <span>{provider().connected ? "Re-link via code" : "Link with device code"}</span>
                    </button>
                  </div>
                </Show>

                <form
                  class={styles.keyForm}
                  onSubmit={(e) => void handleSaveApiKey(provider().id, e)}
                >
                  <div class={styles.secretWrap}>
                    <input
                      type={dialogKeyVisible() ? "text" : "password"}
                      autocomplete="off"
                      spellcheck={false}
                      class={`${styles.input} ${styles.secretInput}`}
                      aria-label={`${provider().display_name} API key`}
                      placeholder={
                        provider().has_key
                          ? `Saved (${provider().secret_hint ?? "••••"}) — enter to replace`
                          : `Paste ${provider().display_name} API key`
                      }
                      value={dialogKeyDraft()}
                      onInput={(e) => setDialogKeyDraft(e.currentTarget.value)}
                    />
                    <button
                      type="button"
                      class={styles.secretEyeBtn}
                      aria-label={
                        dialogKeyVisible()
                          ? `Hide ${provider().display_name} API key`
                          : `Show ${provider().display_name} API key`
                      }
                      aria-pressed={dialogKeyVisible()}
                      onClick={() => setDialogKeyVisible((v) => !v)}
                    >
                      <Show when={dialogKeyVisible()} fallback={<IconEye size={16} />}>
                        <IconEyeOff size={16} />
                      </Show>
                    </button>
                  </div>
                  <button
                    type="submit"
                    class={primitiveStyles.btnSecondary}
                    data-focus-id={`debrid-save-key-${provider().id}`}
                    disabled={isBusy() || !dialogKeyDraft().trim()}
                  >
                    Save key
                  </button>
                </form>
              </div>
            );
          }}
        </Show>
      </NuvioDialog>

      {/* Template Edit Dialog */}
      <NuvioDialog
        open={templateEditor() !== null}
        title={templateEditor() === "description" ? "Description template" : "Name template"}
        onClose={closeTemplateDialog}
      >
        <form class={styles.dialogStack} onSubmit={saveTemplateDialog}>
          <p class={styles.dialogHelper}>
            {templateEditor() === "description"
              ? "Controls the metadata shown under each result. Leave blank to use the original result details."
              : "Controls how result names appear. Leave blank to use the original result name."}
          </p>
          <textarea
            class={`${styles.input} ${styles.templateTextarea}`}
            rows={4}
            autocomplete="off"
            spellcheck={false}
            aria-label={templateEditor() === "description" ? "Description template" : "Name template"}
            placeholder={
              templateEditor() === "description"
                ? "Leave blank for original format"
                : "Leave blank for default format"
            }
            value={templateDraft()}
            onInput={(e) => setTemplateDraft(e.currentTarget.value)}
          />
          <div class={styles.dialogActionsRow}>
            <button
              type="button"
              class={primitiveStyles.btnSecondary}
              onClick={() => setTemplateDraft("")}
            >
              Reset
            </button>
            <div class={styles.actionRow}>
              <button
                type="button"
                class={primitiveStyles.btnSecondary}
                onClick={closeTemplateDialog}
              >
                Cancel
              </button>
              <button type="submit" class={primitiveStyles.btnPrimary}>
                Save
              </button>
            </div>
          </div>
        </form>
      </NuvioDialog>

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
