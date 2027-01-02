import { createMemo, createSignal, For, onCleanup, onMount, Show } from "solid-js";
import {
  LoadingArc,
  NuvioDialog,
  NuvioScreen,
  primitiveStyles,
  showToast,
  Switch,
} from "../components/Primitives";
import {
  IconBrandEmby,
  IconBrandPlex,
  IconBrandSilo,
  IconCheck,
  IconCopy,
  IconExternalLink,
  IconFolder,
  IconRefresh,
  IconTrash,
} from "../core/icons";
import { ipc, isTauriRuntime, normalizeError } from "../core/ipc";
import { safeExternalUrl } from "../core/librarySourcesIpc";
import {
  formatPairingCode,
  MEDIA_SERVER_PROVIDERS,
  mediaEnginesIpc,
  resolvePlexServerAddress,
  validateServerAddress,
  type MediaServerProviderId,
  type PlexPinStart,
  type PlexServerCandidate,
  type ServerConnectionDto,
} from "../core/mediaEnginesIpc";
import { router } from "../core/router";
import styles from "./MediaServersScreen.module.css";

const PLEX_POLL_INTERVAL_MS = 2_500;
const PLEX_LINK_URL = "https://plex.tv/link";

function providerLabel(id: MediaServerProviderId): string {
  return MEDIA_SERVER_PROVIDERS.find((p) => p.id === id)?.label ?? id;
}

function brandTileClass(id: MediaServerProviderId): string {
  switch (id) {
    case "jellyfin":
      return `${styles.brandTile} ${styles.brandJellyfin}`;
    case "emby":
      return `${styles.brandTile} ${styles.brandEmby}`;
    case "plex":
      return `${styles.brandTile} ${styles.brandPlex}`;
    case "silo":
      return `${styles.brandTile} ${styles.brandSilo}`;
  }
}

function ProviderLogo(props: { id: MediaServerProviderId; size?: "sm" | "lg" }) {
  const isLg = () => props.size === "lg";
  switch (props.id) {
    case "jellyfin":
      return (
        <img
          src="/brand/jellyfin_logo.png"
          alt=""
          class={isLg() ? styles.brandImg : undefined}
        />
      );
    case "emby":
      return <IconBrandEmby size={isLg() ? 26 : 16} />;
    case "plex":
      return <IconBrandPlex size={isLg() ? 24 : 15} />;
    case "silo":
      return <IconBrandSilo size={isLg() ? 28 : 16} />;
  }
}

export function MediaServersScreen(props: {
  onToggleFullscreen?: () => void;
  embedded?: boolean;
}) {
  const [servers, setServers] = createSignal<ServerConnectionDto[]>([]);
  const [loading, setLoading] = createSignal(true);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);

  // Add Server modal state (strictly 4 providers: jellyfin, emby, plex, silo)
  const [addDialogOpen, setAddDialogOpen] = createSignal(false);
  const [activeTab, setActiveTab] = createSignal<MediaServerProviderId>("jellyfin");
  const [address, setAddress] = createSignal("");
  const [username, setUsername] = createSignal("");
  const [password, setPassword] = createSignal("");
  const [displayName, setDisplayName] = createSignal("");
  const [formError, setFormError] = createSignal<string | null>(null);

  // Plex PIN flow state
  const [plexPin, setPlexPin] = createSignal<PlexPinStart | null>(null);
  const [plexStatusText, setPlexStatusText] = createSignal<string | null>(null);
  const [plexPolling, setPlexPolling] = createSignal(false);
  const [plexResources, setPlexResources] = createSignal<PlexServerCandidate[]>([]);
  const [connectingServerId, setConnectingServerId] = createSignal<string | null>(null);

  // Library selector modal state
  const [libraryTarget, setLibraryTarget] = createSignal<ServerConnectionDto | null>(null);
  const [selectedLibIds, setSelectedLibIds] = createSignal<Set<string>>(new Set());
  const [savingLibs, setSavingLibs] = createSignal(false);
  const [libraryError, setLibraryError] = createSignal<string | null>(null);

  // Remove confirm dialog state
  const [removeTarget, setRemoveTarget] = createSignal<ServerConnectionDto | null>(null);

  let disposed = false;
  let loadSeq = 0;
  let plexPollGen = 0;
  let plexPollTimer: number | undefined;

  const stopPlexPolling = () => {
    plexPollGen += 1;
    if (plexPollTimer !== undefined) {
      window.clearTimeout(plexPollTimer);
      plexPollTimer = undefined;
    }
    setPlexPolling(false);
  };

  onCleanup(() => {
    disposed = true;
    stopPlexPolling();
  });

  const loadServers = async () => {
    const seq = ++loadSeq;
    if (!isTauriRuntime()) {
      setLoading(false);
      return;
    }
    setLoading(true);
    setError(null);
    try {
      const list = await mediaEnginesIpc.serversList();
      if (disposed || seq !== loadSeq) return;
      setServers(list);
    } catch (err) {
      if (disposed || seq !== loadSeq) return;
      setError(normalizeError(err));
    } finally {
      if (!disposed && seq === loadSeq) setLoading(false);
    }
  };

  onMount(() => {
    void loadServers();
  });

  const activeProviderMeta = createMemo(
    () => MEDIA_SERVER_PROVIDERS.find((p) => p.id === activeTab()) ?? MEDIA_SERVER_PROVIDERS[0],
  );

  const switchProviderTab = (tab: MediaServerProviderId) => {
    if (tab === activeTab()) return;
    stopPlexPolling();
    setActiveTab(tab);
    setFormError(null);
    setPassword("");
    if (tab !== "plex") {
      setPlexPin(null);
      setPlexResources([]);
      setPlexStatusText(null);
    }
  };

  const upsertServer = (conn: ServerConnectionDto) => {
    setServers((prev) => {
      const idx = prev.findIndex((s) => s.id === conn.id);
      if (idx >= 0) {
        const next = [...prev];
        next[idx] = conn;
        return next;
      }
      return [...prev, conn];
    });
  };

  const openAddProvider = (tab: MediaServerProviderId) => {
    switchProviderTab(tab);
    setFormError(null);
    setAddDialogOpen(true);
  };

  const closeAddDialog = () => {
    stopPlexPolling();
    setAddDialogOpen(false);
    setFormError(null);
    setPassword("");
  };

  const handleCredentialSignIn = async (e: Event) => {
    e.preventDefault();
    const tab = activeTab();
    if (tab === "plex") return;

    const addrErr = validateServerAddress(address());
    if (addrErr) {
      setFormError(addrErr);
      return;
    }
    const user = username().trim();
    if (!user) {
      setFormError("Enter a username.");
      return;
    }
    if (!isTauriRuntime()) {
      setFormError("Connecting to media servers requires the desktop runtime.");
      return;
    }

    setBusy(true);
    setFormError(null);
    setError(null);
    const trimmedName = displayName().trim() || null;
    const rawPassword = password();
    try {
      const conn =
        tab === "silo"
          ? await mediaEnginesIpc.serversSiloLogin({
              address: address().trim(),
              username: user,
              password: rawPassword,
              name: trimmedName,
            })
          : await mediaEnginesIpc.serversSignInJellyfinEmby({
              provider_id: tab,
              address: address().trim(),
              username: user,
              password: rawPassword,
              name: trimmedName,
            });
      if (disposed) return;
      upsertServer(conn);
      setPassword("");
      setUsername("");
      setAddress("");
      setDisplayName("");
      setAddDialogOpen(false);
      showToast(`Connected to ${conn.name}`);
    } catch (err) {
      if (!disposed) setFormError(normalizeError(err));
    } finally {
      if (!disposed) setBusy(false);
    }
  };

  const schedulePlexPoll = (pinId: number, expiresAtMs: number, gen: number) => {
    if (disposed || gen !== plexPollGen) return;
    plexPollTimer = window.setTimeout(() => {
      void pollPlexOnce(pinId, expiresAtMs, gen);
    }, PLEX_POLL_INTERVAL_MS);
  };

  const pollPlexOnce = async (pinId: number, expiresAtMs: number, gen: number) => {
    if (disposed || gen !== plexPollGen) return;
    if (expiresAtMs > 0 && Date.now() >= expiresAtMs) {
      stopPlexPolling();
      setPlexPin(null);
      setPlexStatusText("PIN expired. Start a new pairing code.");
      return;
    }
    try {
      const res = await mediaEnginesIpc.serversPlexPinPoll(pinId);
      if (disposed || gen !== plexPollGen) return;
      if (res.status === "authorized") {
        stopPlexPolling();
        setPlexResources(res.servers);
        setPlexStatusText(
          res.servers.length > 0
            ? "Account authorized. Choose a Plex server below."
            : "Account authorized, but no reachable Plex servers were found.",
        );
        return;
      }
      if (res.status === "expired") {
        stopPlexPolling();
        setPlexPin(null);
        setPlexStatusText("PIN expired. Start a new pairing code.");
        return;
      }
      setPlexStatusText("Waiting for confirmation at plex.tv/link…");
      schedulePlexPoll(pinId, expiresAtMs, gen);
    } catch (err) {
      if (disposed || gen !== plexPollGen) return;
      stopPlexPolling();
      setFormError(normalizeError(err));
      setPlexStatusText(null);
    }
  };

  const handleStartPlexPin = async () => {
    if (!isTauriRuntime()) {
      setFormError("Plex PIN pairing requires the desktop runtime.");
      return;
    }
    stopPlexPolling();
    setFormError(null);
    setPlexResources([]);
    setPlexStatusText("Requesting pairing code…");
    setBusy(true);
    try {
      const pin = await mediaEnginesIpc.serversPlexPinStart();
      if (disposed) return;
      setPlexPin(pin);
      setPlexPolling(true);
      setPlexStatusText("Waiting for confirmation at plex.tv/link…");
      const gen = plexPollGen;
      schedulePlexPoll(pin.pin_id, pin.expires_at_ms, gen);
    } catch (err) {
      if (!disposed) {
        setFormError(normalizeError(err));
        setPlexStatusText(null);
      }
    } finally {
      if (!disposed) setBusy(false);
    }
  };

  const openPlexLink = async (rawUrl?: string) => {
    const target = safeExternalUrl(rawUrl || PLEX_LINK_URL) ?? PLEX_LINK_URL;
    try {
      await ipc.openExternalUrl(target);
    } catch (err) {
      setFormError(normalizeError(err));
    }
  };

  const copyPlexCode = async (code: string) => {
    try {
      await ipc.copyClipboard(code);
      showToast("Pairing code copied");
    } catch (err) {
      setFormError(normalizeError(err));
    }
  };

  const handlePlexConnect = async (resource: PlexServerCandidate) => {
    const resolvedAddr = resolvePlexServerAddress(resource);
    setConnectingServerId(resource.machine_id);
    setFormError(null);
    try {
      const conn = await mediaEnginesIpc.serversPlexConnect(
        resource.machine_id,
        resource.name,
        resolvedAddr,
      );
      if (disposed) return;
      upsertServer(conn);
      setPlexPin(null);
      setPlexResources([]);
      setPlexStatusText(null);
      setAddDialogOpen(false);
      showToast(`Connected to ${conn.name}`);
    } catch (err) {
      if (!disposed) setFormError(normalizeError(err));
    } finally {
      if (!disposed) setConnectingServerId(null);
    }
  };

  const handleToggleServer = async (conn: ServerConnectionDto, enabled: boolean) => {
    setError(null);
    try {
      const next = await mediaEnginesIpc.serversToggle(conn.id, enabled);
      if (!disposed) setServers(next);
    } catch (err) {
      if (!disposed) setError(normalizeError(err));
    }
  };

  const confirmRemoveServer = async () => {
    const target = removeTarget();
    if (!target) return;
    setRemoveTarget(null);
    setError(null);
    try {
      const next = await mediaEnginesIpc.serversRemove(target.id);
      if (disposed) return;
      setServers(next);
      showToast(`Removed ${target.name}`);
    } catch (err) {
      if (!disposed) setError(normalizeError(err));
    }
  };

  const openLibraryPicker = (conn: ServerConnectionDto) => {
    const preselected = new Set<string>();
    for (const lib of conn.libraries) {
      if (lib.selected) preselected.add(lib.id);
    }
    setSelectedLibIds(preselected);
    setLibraryError(null);
    setLibraryTarget(conn);
  };

  const closeLibraryPicker = () => {
    if (savingLibs()) return;
    setLibraryError(null);
    setLibraryTarget(null);
  };

  const toggleLibraryChoice = (libId: string) => {
    setSelectedLibIds((prev) => {
      const next = new Set(prev);
      if (next.has(libId)) next.delete(libId);
      else next.add(libId);
      return next;
    });
  };

  const handleSaveLibraries = async () => {
    const target = libraryTarget();
    if (!target || savingLibs()) return;
    setSavingLibs(true);
    setLibraryError(null);
    try {
      const updated = await mediaEnginesIpc.serversSelectLibraries(
        target.id,
        Array.from(selectedLibIds()),
      );
      if (disposed) return;
      upsertServer(updated);
      setLibraryError(null);
      setLibraryTarget(null);
      showToast(`Updated libraries for ${updated.name}`);
    } catch (err) {
      if (!disposed) setLibraryError(normalizeError(err));
    } finally {
      if (!disposed) setSavingLibs(false);
    }
  };

  const providerDescription = (id: MediaServerProviderId) => {
    switch (id) {
      case "jellyfin":
        return "Sign in with your server address and Jellyfin user.";
      case "emby":
        return "Sign in with your server address and Emby user.";
      case "plex":
        return "Sign in with your Plex account.";
      case "silo":
        return "Sign in with your Silo account.";
    }
  };

  const body = () => (
    <div class={styles.root} data-focus-group="media_servers_root">
      <div class={styles.sectionBlock}>
        <span class={styles.sectionLabel}>SERVERS</span>
        <Show when={error()}>
          {(msg) => (
            <div class={styles.errorBox} role="alert">
              {msg()}
            </div>
          )}
        </Show>

        <Show when={!loading()} fallback={<div class={styles.emptyCard}><LoadingArc size={20} /></div>}>
          <Show
            when={servers().length > 0}
            fallback={<div class={styles.emptyCard}>No servers connected yet.</div>}
          >
            <div class={styles.list} aria-label="Connected media servers">
              <For each={servers()}>
                {(conn) => {
                  const selectedCount = () => conn.libraries.filter((l) => l.selected).length;
                  const directPlay = () => conn.direct_play_all ?? true;
                  return (
                    <article
                      class={`${styles.serverCard} ${
                        !conn.enabled ? styles.serverCardDisabled : ""
                      }`}
                    >
                      <div class={styles.serverTop}>
                        <div class={styles.identity}>
                          <div class={brandTileClass(conn.provider_id)}>
                            <ProviderLogo id={conn.provider_id} size="lg" />
                          </div>
                          <div style={{ "min-width": 0 }}>
                            <div class={styles.serverNameRow}>
                              <h3 class="type-title-medium">{conn.name}</h3>
                              <span class={`${styles.badge} ${styles.badgeProvider}`}>
                                {providerLabel(conn.provider_id)}
                              </span>
                              <span
                                class={`${styles.badge} ${directPlay() ? styles.badgeDirectPlay : ""}`}
                              >
                                <Show when={directPlay()}>
                                  <IconCheck size={12} />
                                </Show>
                                {directPlay() ? "Direct Play · libmpv" : "Transcode fallback"}
                              </span>
                            </div>
                            <div class={styles.metaRow}>
                              <span class="type-mono">{conn.address}</span>
                              <Show when={conn.user_name}>
                                <span>User: {conn.user_name}</span>
                              </Show>
                            </div>
                          </div>
                        </div>

                        <Switch
                          checked={conn.enabled}
                          ariaLabel={`${conn.enabled ? "Disable" : "Enable"} ${conn.name}`}
                          onChange={(checked) => void handleToggleServer(conn, checked)}
                        />
                      </div>

                      <div class={styles.libraryRowSummary}>
                        <span>
                          {selectedCount()} of {conn.libraries.length} libraries active
                        </span>
                        <For each={conn.libraries.filter((l) => l.selected).slice(0, 6)}>
                          {(lib) => <span class={styles.libraryChip}>{lib.name}</span>}
                        </For>
                      </div>

                      <div class={styles.actionsRow}>
                        <button
                          type="button"
                          class={primitiveStyles.btnSecondary}
                          data-focus-id={`server-libs-${conn.id}`}
                          onClick={() => openLibraryPicker(conn)}
                        >
                          <IconFolder size={15} />
                          <span>Libraries</span>
                        </button>
                        <button
                          type="button"
                          class={`${primitiveStyles.btnDanger} ${styles.removeBtn}`}
                          data-focus-id={`server-remove-${conn.id}`}
                          onClick={() => setRemoveTarget(conn)}
                        >
                          <IconTrash size={15} />
                          <span>Remove</span>
                        </button>
                      </div>
                    </article>
                  );
                }}
              </For>
            </div>
          </Show>
        </Show>
      </div>

      <div class={styles.sectionBlock}>
        <span class={styles.sectionLabel}>ADD SERVER</span>
        <div class={styles.groupedCard} role="group" aria-label="Add media server">
          <For each={MEDIA_SERVER_PROVIDERS}>
            {(prov, idx) => (
              <>
                <Show when={idx() > 0}>
                  <div class={styles.providerDivider} aria-hidden="true" />
                </Show>
                <button
                  type="button"
                  class={styles.providerRow}
                  data-focus-id={`server-tab-${prov.id}`}
                  onClick={() => openAddProvider(prov.id)}
                >
                  <span class={brandTileClass(prov.id)}>
                    <ProviderLogo id={prov.id} size="lg" />
                  </span>
                  <span class={styles.providerRowText}>
                    <span class={styles.providerRowTitle}>{prov.label}</span>
                    <span class={styles.providerRowDesc}>{providerDescription(prov.id)}</span>
                  </span>
                </button>
              </>
            )}
          </For>
        </div>
      </div>
    </div>
  );

  return (
    <>
      <Show
        when={props.embedded}
        fallback={
          <NuvioScreen
            title="Media Servers"
            subtitle="Connect Jellyfin, Emby, Plex, or Silo with direct libmpv playback"
            onBack={() => router.pop()}
            onToggleFullscreen={props.onToggleFullscreen}
            actions={
              <button
                type="button"
                class={primitiveStyles.btnSecondary}
                data-focus-id="servers-refresh"
                disabled={loading()}
                onClick={() => void loadServers()}
              >
                <IconRefresh size={15} />
                <span>Refresh</span>
              </button>
            }
          >
            {body()}
          </NuvioScreen>
        }
      >
        {body()}
      </Show>

      {/* Add Server Sign-in Dialog */}
      <NuvioDialog
        open={addDialogOpen()}
        title={`Add ${activeProviderMeta().label} Server`}
        onClose={closeAddDialog}
      >
        <Show when={formError()}>
          {(msg) => (
            <div class={styles.errorBox} role="alert">
              {msg()}
            </div>
          )}
        </Show>

        <Show
          when={activeTab() === "plex"}
          fallback={
            <form class={styles.formGrid} onSubmit={(e) => void handleCredentialSignIn(e)}>
              <label class={`${styles.field} ${styles.fieldWide}`}>
                <span class={styles.label}>Server URL</span>
                <input
                  type="text"
                  class={styles.input}
                  autocomplete="url"
                  placeholder={activeProviderMeta().hint}
                  value={address()}
                  onInput={(e) => {
                    setAddress(e.currentTarget.value);
                    if (formError()) setFormError(null);
                  }}
                />
              </label>

              <label class={styles.field}>
                <span class={styles.label}>Username</span>
                <input
                  type="text"
                  class={styles.input}
                  autocomplete="username"
                  placeholder="Account username"
                  value={username()}
                  onInput={(e) => setUsername(e.currentTarget.value)}
                />
              </label>

              <label class={styles.field}>
                <span class={styles.label}>Password</span>
                <input
                  type="password"
                  class={styles.input}
                  autocomplete="current-password"
                  placeholder="Password"
                  value={password()}
                  onInput={(e) => setPassword(e.currentTarget.value)}
                />
              </label>

              <label class={`${styles.field} ${styles.fieldWide}`}>
                <span class={styles.label}>Display Name (optional)</span>
                <input
                  type="text"
                  class={styles.input}
                  placeholder={`Home ${activeProviderMeta().label}`}
                  value={displayName()}
                  onInput={(e) => setDisplayName(e.currentTarget.value)}
                />
              </label>

              <div class={`${styles.fieldWide} ${styles.formFooter}`}>
                <p class={styles.hintText}>
                  Credentials authenticate directly against your server and tokens stay in the OS secret vault.
                </p>
                <div class={styles.actionsRow}>
                  <button
                    type="button"
                    class={primitiveStyles.btnSecondary}
                    onClick={closeAddDialog}
                  >
                    Cancel
                  </button>
                  <button
                    type="submit"
                    class={primitiveStyles.btnPrimary}
                    data-focus-id="server-signin-submit"
                    disabled={busy() || !address().trim() || !username().trim()}
                  >
                    <Show when={busy()}>
                      <LoadingArc size={16} />
                    </Show>
                    <span>Sign In to {activeProviderMeta().label}</span>
                  </button>
                </div>
              </div>
            </form>
          }
        >
          <div class={styles.plexStage}>
            <div class={styles.formFooter}>
              <div>
                <h3 class="type-title-medium">Link your Plex account</h3>
                <p class={styles.hintText}>
                  Start a PIN, open plex.tv/link, enter the code, then select your server.
                </p>
              </div>
              <div class={styles.actionsRow}>
                <button
                  type="button"
                  class={primitiveStyles.btnPrimary}
                  data-focus-id="plex-start-pin"
                  disabled={busy()}
                  onClick={() => void handleStartPlexPin()}
                >
                  <Show when={busy()}>
                    <LoadingArc size={16} />
                  </Show>
                  <span>{plexPin() ? "New PIN" : "Start PIN"}</span>
                </button>
                <Show when={plexPolling()}>
                  <button
                    type="button"
                    class={primitiveStyles.btnSecondary}
                    onClick={() => {
                      stopPlexPolling();
                      setPlexStatusText("Polling paused.");
                    }}
                  >
                    Cancel
                  </button>
                </Show>
              </div>
            </div>

            <Show when={plexPin()}>
              {(pin) => (
                <div class={styles.plexCodeRow}>
                  <div class={styles.plexCodeBox}>
                    <span class={styles.plexCode}>{formatPairingCode(pin().code)}</span>
                    <button
                      type="button"
                      class={primitiveStyles.iconActionBtn}
                      aria-label="Copy Plex PIN code"
                      onClick={() => void copyPlexCode(pin().code)}
                    >
                      <IconCopy size={18} />
                    </button>
                  </div>

                  <button
                    type="button"
                    class={primitiveStyles.btnSecondary}
                    data-focus-id="plex-open-link"
                    onClick={() => void openPlexLink(pin().auth_url)}
                  >
                    <IconExternalLink size={16} />
                    <span>Open plex.tv/link</span>
                  </button>
                </div>
              )}
            </Show>

            <Show when={plexStatusText()}>
              {(text) => (
                <div class={styles.plexPollRow} role="status">
                  <Show when={plexPolling()}>
                    <LoadingArc size={16} />
                  </Show>
                  <span>{text()}</span>
                </div>
              )}
            </Show>

            <Show when={plexResources().length > 0}>
              <div class={styles.resourceList}>
                <For each={plexResources()}>
                  {(res) => (
                    <div class={styles.resourceRow}>
                      <div class={styles.resourceMeta}>
                        <span class="type-title-medium">{res.name}</span>
                        <span class={styles.metaRow}>
                          <span class="type-mono">{resolvePlexServerAddress(res)}</span>
                          <Show when={res.owned}>
                            <span class={styles.badge}>Owned</span>
                          </Show>
                          <Show when={res.local}>
                            <span class={styles.badge}>Local</span>
                          </Show>
                        </span>
                      </div>
                      <button
                        type="button"
                        class={primitiveStyles.btnPrimary}
                        disabled={connectingServerId() === res.machine_id}
                        onClick={() => void handlePlexConnect(res)}
                      >
                        <Show when={connectingServerId() === res.machine_id}>
                          <LoadingArc size={15} />
                        </Show>
                        <span>Connect</span>
                      </button>
                    </div>
                  )}
                </For>
              </div>
            </Show>
          </div>
        </Show>
      </NuvioDialog>

      {/* Library Selector Modal */}
      <NuvioDialog
        open={libraryTarget() != null}
        title={`Libraries — ${libraryTarget()?.name ?? ""}`}
        onClose={closeLibraryPicker}
        actions={
          <>
            <button
              type="button"
              class={primitiveStyles.btnSecondary}
              disabled={savingLibs()}
              onClick={closeLibraryPicker}
            >
              Cancel
            </button>
            <button
              type="button"
              class={primitiveStyles.btnPrimary}
              data-focus-id="server-libs-save"
              disabled={savingLibs()}
              onClick={() => void handleSaveLibraries()}
            >
              {savingLibs() ? "Saving…" : "Save Libraries"}
            </button>
          </>
        }
      >
        <Show when={libraryError()}>
          {(msg) => (
            <div class={styles.errorBox} role="alert">
              {msg()}
            </div>
          )}
        </Show>
        <div class={styles.actionsRow} style={{ "justify-content": "space-between" }}>
          <span class="nuvio-body-sm" style={{ color: "var(--text-secondary)" }}>
            Choose which libraries appear in Home, Library, and Search.
          </span>
          <div class={styles.actionsRow}>
            <button
              type="button"
              class={primitiveStyles.btnSecondary}
              onClick={() => {
                const target = libraryTarget();
                if (!target) return;
                setSelectedLibIds(new Set(target.libraries.map((l) => l.id)));
              }}
            >
              Select All
            </button>
            <button
              type="button"
              class={primitiveStyles.btnSecondary}
              onClick={() => setSelectedLibIds(new Set<string>())}
            >
              Clear
            </button>
          </div>
        </div>

        <Show
          when={(libraryTarget()?.libraries.length ?? 0) > 0}
          fallback={
            <p class={styles.hintText}>No libraries reported by this server.</p>
          }
        >
          <div class={styles.libraryPickerList}>
            <For each={libraryTarget()?.libraries ?? []}>
              {(lib) => (
                <label class={styles.libraryOption}>
                  <span class={styles.libraryOptionLeft}>
                    <input
                      type="checkbox"
                      class={styles.checkbox}
                      checked={selectedLibIds().has(lib.id)}
                      onChange={() => toggleLibraryChoice(lib.id)}
                    />
                    <span class="type-body-medium">{lib.name}</span>
                  </span>
                  <span class={styles.libraryChip}>{lib.kind}</span>
                </label>
              )}
            </For>
          </div>
        </Show>
      </NuvioDialog>

      {/* Remove Server Confirmation Dialog */}
      <NuvioDialog
        open={removeTarget() != null}
        title="Remove Media Server"
        onClose={() => setRemoveTarget(null)}
        actions={
          <>
            <button
              type="button"
              class={primitiveStyles.btnSecondary}
              onClick={() => setRemoveTarget(null)}
            >
              Cancel
            </button>
            <button
              type="button"
              class={primitiveStyles.btnDanger}
              data-focus-id="server-remove-confirm"
              onClick={() => void confirmRemoveServer()}
            >
              Remove Server
            </button>
          </>
        }
      >
        <p class="nuvio-body-md" style={{ margin: 0, color: "var(--text-secondary)" }}>
          Disconnect <strong>{removeTarget()?.name}</strong> and delete its saved vault credentials on this device?
        </p>
      </NuvioDialog>
    </>
  );
}
