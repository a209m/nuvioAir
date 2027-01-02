import { createEffect, createMemo, createSignal, For, onCleanup, onMount, Show } from "solid-js";
import { LoadingArc, NuvioDialog, NuvioScreen, NuvioSurfaceCard, primitiveStyles, showToast, Switch } from "../components/Primitives";
import {
  IconAlertTriangle,
  IconDragLines,
  IconRefreshFilled,
  IconServer,
  IconSettings,
  IconShield,
  IconTrashFilled,
} from "../core/icons";
import { t } from "../core/i18nReactive";
import { ipc, isTauriRuntime, normalizeError } from "../core/ipc";
import {
  computeConfigureUrl,
  librarySourcesIpc,
  normalizeAddonManifestUrl,
  resolveArtworkUrl,
  safeExternalUrl,
  type AddAddonResultDto,
  type AddonManifestDto,
  type ManagedAddonDto,
} from "../core/librarySourcesIpc";
import { mediaEnginesIpc, type UsenetSources } from "../core/mediaEnginesIpc";
import { router } from "../core/router";
import styles from "./AddonsScreen.module.css";

function manifestSummary(m: AddonManifestDto): string {
  const typesLabel = m.types
    .map((tp) => tp.charAt(0).toUpperCase() + tp.slice(1))
    .join(" / ");
  const resLabel = m.resources.map((r) => r.name).join(", ");
  return [typesLabel, resLabel].filter(Boolean).join(" • ");
}

const IconExtension = () => (
  <svg width="34" height="34" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
    <path d="M20.5 11H19V7c0-1.1-.9-2-2-2h-4V3.5a2.5 2.5 0 0 0-5 0V5H4c-1.1 0-1.99.9-1.99 2v3.8H3.5c1.49 0 2.7 1.21 2.7 2.7s-1.21 2.7-2.7 2.7H2V20c0 1.1.9 2 2 2h3.8v-1.5c0-1.49 1.21-2.7 2.7-2.7s2.7 1.21 2.7 2.7V22H17c1.1 0 2-.9 2-2v-4h1.5a2.5 2.5 0 0 0 0-5z" />
  </svg>
);

function TrackingAddonConsentDialog(props: {
  pending: AddAddonResultDto | null;
  busy: boolean;
  onDecision: (granted: boolean) => void;
}) {
  const [acknowledged, setAcknowledged] = createSignal(false);

  createEffect(() => {
    if (props.pending) setAcknowledged(false);
  });

  return (
    <NuvioDialog
      open={props.pending != null}
      title="Tracking Addon Permission"
      onClose={() => props.onDecision(false)}
      actions={
        <>
          <button
            type="button"
            class={primitiveStyles.btnSecondary}
            disabled={props.busy}
            onClick={() => props.onDecision(false)}
          >
            Decline
          </button>
          <button
            type="button"
            class={primitiveStyles.btnPrimary}
            data-focus-id="addon-consent-allow"
            disabled={props.busy || !acknowledged()}
            onClick={() => props.onDecision(true)}
          >
            Allow & Install
          </button>
        </>
      }
    >
      <div class="nuvio-body-md" style={{ color: "var(--text-secondary)" }}>
        <strong>{props.pending?.manifest?.name ?? props.pending?.manifest_url}</strong> requests
        tracking resources that receive your playback activity and library changes:
      </div>
      <div class={styles.consentList}>
        <For each={props.pending?.tracking_resources ?? ["player", "library"]}>
          {(res) => (
            <div style={{ display: "flex", "align-items": "center", gap: "8px" }}>
              <IconShield size={15} />
              <span class="type-mono nuvio-label-sm">{res}</span>
            </div>
          )}
        </For>
      </div>
      <label class={styles.consentCheck}>
        <input
          type="checkbox"
          checked={acknowledged()}
          onChange={(e) => setAcknowledged(e.currentTarget.checked)}
        />
        <span>I trust this addon with my playback and library events.</span>
      </label>
    </NuvioDialog>
  );
}

export function AddonsScreen(props: {
  onToggleFullscreen?: () => void;
  embedded?: boolean;
  initialManifestUrl?: string;
}) {
  const [addons, setAddons] = createSignal<ManagedAddonDto[]>([]);
  const [usenetSources, setUsenetSources] = createSignal<UsenetSources | null>(null);
  const [draggingUrl, setDraggingUrl] = createSignal<string | null>(null);
  const [installUrl, setInstallUrl] = createSignal(props.initialManifestUrl?.trim() ?? "");
  const [loading, setLoading] = createSignal(isTauriRuntime());
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [pendingConsent, setPendingConsent] = createSignal<AddAddonResultDto | null>(null);
  let installInputRef: HTMLInputElement | undefined;

  createEffect(() => {
    const incoming = props.initialManifestUrl?.trim();
    if (!incoming) return;
    setInstallUrl(incoming);
    queueMicrotask(() => {
      if (!mounted) return;
      installInputRef?.scrollIntoView({ block: "center" });
      installInputRef?.focus();
      installInputRef?.select();
    });
  });

  let reqSeq = 0;
  let mounted = true;
  onCleanup(() => {
    mounted = false;
  });

  const usesPrimaryAddons = createMemo(() => addons().some((a) => a.uses_primary_addons));
  const hasConfiguredUsenet = createMemo(() => {
    const src = usenetSources();
    return Boolean(src && (src.providers.length > 0 || src.indexers.length > 0));
  });

  const loadAddons = async () => {
    const seq = ++reqSeq;
    if (isTauriRuntime()) setLoading(true);
    setError(null);
    try {
      const [list, usenet] = await Promise.all([
        librarySourcesIpc.addonsList(),
        isTauriRuntime() ? mediaEnginesIpc.usenetGetSources().catch(() => null) : Promise.resolve(null),
      ]);
      if (!mounted || seq !== reqSeq) return;
      setAddons(list);
      setUsenetSources(usenet);
    } catch (err) {
      if (!mounted || seq !== reqSeq) return;
      setError(normalizeError(err));
    } finally {
      if (mounted && seq === reqSeq) setLoading(false);
    }
  };

  const handleToggleUsenet = async (enabled: boolean) => {
    const current = usenetSources();
    if (!current) return;
    setError(null);
    try {
      const next = await mediaEnginesIpc.usenetSaveSources({
        enabled,
        first_use_accepted: current.first_use_accepted ?? enabled,
        providers: current.providers.map((p) => ({
          id: p.id,
          name: p.name,
          host: p.host,
          port: p.port,
          tls: p.tls,
          connections: p.connections,
          enabled: p.enabled,
          priority: p.priority,
        })),
        indexers: current.indexers.map((ix) => ({
          id: ix.id,
          name: ix.name,
          api_url: ix.api_url,
          api_path: ix.api_path,
          enabled: ix.enabled,
          priority: ix.priority,
          fetch_results_limit: ix.fetch_results_limit,
        })),
        configuration: current.configuration,
        sort: current.sort,
      });
      if (!mounted) return;
      setUsenetSources(next);
    } catch (err) {
      if (!mounted) return;
      setError(normalizeError(err));
    }
  };

  const handleDropReorder = async (targetUrl: string) => {
    const fromUrl = draggingUrl();
    setDraggingUrl(null);
    if (!fromUrl || fromUrl === targetUrl || usesPrimaryAddons()) return;
    const list = addons();
    const fromIdx = list.findIndex((a) => a.manifest_url === fromUrl);
    const toIdx = list.findIndex((a) => a.manifest_url === targetUrl);
    if (fromIdx < 0 || toIdx < 0) return;
    const next = [...list];
    const [moved] = next.splice(fromIdx, 1);
    next.splice(toIdx, 0, moved!);
    try {
      const saved = await librarySourcesIpc.addonsReorder(next.map((a) => a.manifest_url));
      if (!mounted) return;
      setAddons(saved);
    } catch (err) {
      if (!mounted) return;
      setError(normalizeError(err));
    }
  };

  onMount(() => {
    void loadAddons();
  });

  const handleInstall = async (e: Event) => {
    e.preventDefault();
    const normalized = normalizeAddonManifestUrl(installUrl());
    if (!normalized) {
      setError("Enter a valid stremio:// or https:// manifest.json URL.");
      return;
    }
    setBusy(true);
    setError(null);
    try {
      const res = await librarySourcesIpc.addonsAdd(normalized);
      if (!mounted) return;
      if (res.needs_tracking_consent) {
        setPendingConsent(res);
      } else {
        setAddons(res.addons);
        setInstallUrl("");
        showToast(`Installed ${res.manifest?.name ?? "addon"}`);
      }
    } catch (err) {
      if (!mounted) return;
      setError(normalizeError(err));
    } finally {
      if (mounted) setBusy(false);
    }
  };

  const handleConsentDecision = async (granted: boolean) => {
    const pending = pendingConsent();
    if (!pending) return;
    setBusy(true);
    setError(null);
    try {
      await librarySourcesIpc.addonsConfirmTracking(pending.manifest_url, granted);
      const list = await librarySourcesIpc.addonsList();
      if (!mounted) return;
      setAddons(list);
      setPendingConsent(null);
      if (granted) {
        setInstallUrl("");
        showToast("Tracking addon installed");
      } else {
        showToast("Installation declined");
      }
    } catch (err) {
      if (!mounted) return;
      setError(normalizeError(err));
    } finally {
      if (mounted) setBusy(false);
    }
  };

  const handleToggleEnabled = async (addon: ManagedAddonDto, enabled: boolean) => {
    setError(null);
    try {
      const next = await librarySourcesIpc.addonsSetEnabled(addon.manifest_url, enabled);
      if (!mounted) return;
      setAddons(next);
    } catch (err) {
      if (!mounted) return;
      setError(normalizeError(err));
    }
  };

  const handleMove = async (idx: number, delta: -1 | 1) => {
    const list = addons();
    const target = idx + delta;
    if (target < 0 || target >= list.length) return;
    const next = [...list];
    const [moved] = next.splice(idx, 1);
    next.splice(target, 0, moved!);
    try {
      const saved = await librarySourcesIpc.addonsReorder(next.map((a) => a.manifest_url));
      if (!mounted) return;
      setAddons(saved);
    } catch (err) {
      if (!mounted) return;
      setError(normalizeError(err));
    }
  };

  const handleRefreshOne = async (manifestUrl: string) => {
    try {
      const next = await librarySourcesIpc.addonsRefresh(manifestUrl);
      if (!mounted) return;
      setAddons(next);
      showToast("Addon refreshed");
    } catch (err) {
      if (!mounted) return;
      setError(normalizeError(err));
    }
  };

  const handleRefreshAll = async () => {
    if (busy()) return;
    setBusy(true);
    setError(null);
    const snapshot = [...addons()];
    const failures: string[] = [];
    try {
      for (const a of snapshot) {
        if (!mounted) return;
        try {
          const next = await librarySourcesIpc.addonsRefresh(a.manifest_url);
          if (!mounted) return;
          setAddons(next);
        } catch (err) {
          if (!mounted) return;
          failures.push(`${a.name}: ${normalizeError(err)}`);
        }
      }
      if (!mounted) return;
      if (failures.length > 0) {
        setError(`Failed to refresh ${failures.length} addon(s): ${failures.join("; ")}`);
      } else {
        showToast("All addons refreshed");
      }
    } finally {
      if (mounted) setBusy(false);
    }
  };

  const handleRemove = async (addon: ManagedAddonDto) => {
    try {
      const next = await librarySourcesIpc.addonsRemove(addon.manifest_url);
      if (!mounted) return;
      setAddons(next);
      showToast(`Removed ${addon.name}`);
    } catch (err) {
      if (!mounted) return;
      setError(normalizeError(err));
    }
  };

  const openConfigure = async (addon: ManagedAddonDto) => {
    const url = safeExternalUrl(addon.manifest?.configure_url ?? computeConfigureUrl(addon.manifest_url));
    if (!url) return;
    try {
      await ipc.openExternalUrl(url);
    } catch {
      window.open(url, "_blank", "noopener,noreferrer");
    }
  };

  const body = () => (
    <div class={styles.root} data-focus-group="addons_root">
      <Show when={usesPrimaryAddons()}>
        <div class={styles.banner} role="status">
          <IconAlertTriangle size={16} />
          <span>
            This profile uses the primary profile&apos;s addons. Switch to the primary profile to install, reorder, or remove addons.
          </span>
        </div>
      </Show>

      <div class={styles.sectionBlock}>
        <span class={styles.sectionLabel}>Overview</span>
        <NuvioSurfaceCard class={styles.overviewCard}>
          <div class={styles.overviewRow}>
            <div class={styles.overviewStat}>
              <span class={`type-headline-large ${styles.statValue}`}>{addons().length}</span>
              <span class={styles.statLabel}>Addons</span>
            </div>
            <div class={styles.verticalSeparator} aria-hidden="true" />
            <div class={styles.overviewStat}>
              <span class={`type-headline-large ${styles.statValue}`}>
                {addons().filter((a) => a.enabled).length}
              </span>
              <span class={styles.statLabel}>Active</span>
            </div>
            <div class={styles.verticalSeparator} aria-hidden="true" />
            <div class={styles.overviewStat}>
              <span class={`type-headline-large ${styles.statValue}`}>
                {addons().reduce((acc, a) => acc + (a.manifest?.catalog_count ?? 0), 0)}
              </span>
              <span class={styles.statLabel}>Catalogs</span>
            </div>
          </div>
        </NuvioSurfaceCard>
      </div>

      <div class={styles.sectionBlock}>
        <span class={styles.sectionLabel}>Add Addon</span>
        <NuvioSurfaceCard class={styles.installCard}>
          <form class={styles.installForm} onSubmit={(e) => void handleInstall(e)}>
            <input
              ref={(el) => {
                installInputRef = el;
              }}
              type="text"
              class={styles.input}
              aria-label="Addon manifest URL"
              placeholder="Addon URL"
              disabled={busy() || usesPrimaryAddons()}
              value={installUrl()}
              onInput={(e) => setInstallUrl(e.currentTarget.value)}
            />
            <button
              type="submit"
              class={`${primitiveStyles.btnPrimary} ${primitiveStyles.btnPrimaryBlock}`}
              data-focus-id="addons-install-btn"
              disabled={busy() || usesPrimaryAddons() || !installUrl().trim()}
            >
              Install Addon
            </button>
          </form>
        </NuvioSurfaceCard>
      </div>

      <Show when={error()}>
        {(msg) => <div class={styles.errorBox} role="alert">{msg()}</div>}
      </Show>

      <div class={styles.sectionBlock}>
        <span class={styles.sectionLabel}>Installed Addons</span>
        <Show when={!loading()} fallback={<LoadingArc size={28} />}>
          <div class={styles.list}>
            <For each={addons()}>
              {(addon, idx) => {
                const logo = resolveArtworkUrl(addon.manifest?.logo_url);
                const configurable = () =>
                  Boolean(
                    addon.manifest?.behavior_hints.configurable ||
                      addon.manifest?.behavior_hints.configuration_required,
                  );
                return (
                  <article
                    class={`${styles.card} ${!addon.enabled ? styles.cardDisabled : ""} ${
                      draggingUrl() === addon.manifest_url ? styles.cardDragging : ""
                    }`}
                    onDragOver={(e) => {
                      if (!usesPrimaryAddons() && draggingUrl()) e.preventDefault();
                    }}
                    onDrop={() => void handleDropReorder(addon.manifest_url)}
                  >
                    <div class={styles.cardTop}>
                      <div class={styles.identity}>
                        <div class={styles.logoBox}>
                          <Show when={logo} fallback={<IconExtension />}>
                            {(src) => <img class={styles.logoImg} src={src()} alt="" loading="lazy" />}
                          </Show>
                        </div>
                        <div class={styles.titleCol}>
                          <h2 class={`type-headline-large ${styles.addonTitle}`}>
                            {addon.manifest?.name ?? addon.name}
                          </h2>
                          <Show when={addon.manifest?.version}>
                            <span class={styles.versionText}>Version {addon.manifest?.version}</span>
                          </Show>
                        </div>
                      </div>

                      <Switch
                        checked={addon.enabled}
                        disabled={usesPrimaryAddons()}
                        ariaLabel={`${addon.enabled ? "Disable" : "Enable"} ${addon.name}`}
                        onChange={(checked) => void handleToggleEnabled(addon, checked)}
                      />
                    </div>

                    <div class={styles.cardActions}>
                      <button
                        type="button"
                        class={styles.iconBtn}
                        draggable={!usesPrimaryAddons()}
                        disabled={usesPrimaryAddons()}
                        aria-label={`Reorder ${addon.name} (use arrow keys or drag)`}
                        title="Drag to reorder (or press Up/Down)"
                        onDragStart={() => setDraggingUrl(addon.manifest_url)}
                        onDragEnd={() => setDraggingUrl(null)}
                        onKeyDown={(e) => {
                          if (e.key === "ArrowUp") {
                            e.preventDefault();
                            void handleMove(idx(), -1);
                          } else if (e.key === "ArrowDown") {
                            e.preventDefault();
                            void handleMove(idx(), 1);
                          }
                        }}
                      >
                        <IconDragLines size={20} />
                      </button>
                      <button
                        type="button"
                        class={`${styles.iconBtn} ${styles.iconBtnPrimary}`}
                        aria-label={`Refresh ${addon.name}`}
                        title="Refresh"
                        onClick={() => void handleRefreshOne(addon.manifest_url)}
                      >
                        <IconRefreshFilled size={20} />
                      </button>
                      <Show when={configurable()}>
                        <button
                          type="button"
                          class={styles.iconBtn}
                          aria-label={`Configure ${addon.name}`}
                          title="Configure"
                          onClick={() => void openConfigure(addon)}
                        >
                          <IconSettings size={20} />
                        </button>
                      </Show>
                      <button
                        type="button"
                        class={`${styles.iconBtn} ${styles.iconBtnDanger}`}
                        disabled={usesPrimaryAddons()}
                        aria-label={`Remove ${addon.name}`}
                        title="Remove"
                        onClick={() => void handleRemove(addon)}
                      >
                        <IconTrashFilled size={20} />
                      </button>
                    </div>

                    <div class={styles.cardDivider} aria-hidden="true" />

                    <div class={styles.metaRow}>
                      <span class={primitiveStyles.infoBadge}>
                        {!addon.enabled ? "Disabled" : addon.manifest ? "Active" : "Unavailable"}
                      </span>
                      <Show when={addon.manifest}>
                        {(m) => (
                          <>
                            <span class={primitiveStyles.infoBadge}>{m().resources.length} resources</span>
                            <span class={primitiveStyles.infoBadge}>{m().catalog_count} catalogs</span>
                            <Show when={configurable()}>
                              <span class={primitiveStyles.infoBadge}>Configurable</span>
                            </Show>
                          </>
                        )}
                      </Show>
                    </div>

                    <Show when={addon.manifest?.description}>
                      <p class={styles.description}>
                        {addon.manifest?.description}
                      </p>
                    </Show>

                    <Show when={addon.manifest && manifestSummary(addon.manifest)}>
                      {(summary) => <p class={styles.summaryLine}>{summary()}</p>}
                    </Show>

                    <Show when={addon.error_message}>
                      {(msg) => <div class={styles.errorBox}>{msg()}</div>}
                    </Show>
                  </article>
                );
              }}
            </For>

            <Show when={hasConfiguredUsenet()}>
              <article class={styles.card}>
                <div class={styles.cardTop}>
                  <div class={styles.identity}>
                    <div class={styles.logoBox}>
                      <IconServer size={32} />
                    </div>
                    <div class={styles.titleCol}>
                      <h2 class={`type-headline-large ${styles.addonTitle}`}>Built-in Usenet</h2>
                      <p class={styles.description}>
                        Streams NZB releases from configured providers and indexers alongside installed addons.
                      </p>
                    </div>
                  </div>
                  <Switch
                    checked={Boolean(usenetSources()?.enabled)}
                    ariaLabel="Toggle Built-in Usenet"
                    onChange={(checked) => void handleToggleUsenet(checked)}
                  />
                </div>
                <div class={styles.cardDivider} aria-hidden="true" />
                <div class={styles.metaRow}>
                  <span class={primitiveStyles.infoBadge}>
                    {usenetSources()?.enabled ? "Active" : "Disabled"}
                  </span>
                </div>
              </article>
            </Show>
          </div>
        </Show>
      </div>
    </div>
  );

  return (
    <>
      <Show
        when={props.embedded}
        fallback={
          <NuvioScreen
            title={t("addon_title")}
            subtitle="Install, prioritize, and configure Stremio addons"
            onBack={() => router.pop()}
            onToggleFullscreen={props.onToggleFullscreen}
            actions={
              <button
                type="button"
                class={primitiveStyles.btnSecondary}
                data-focus-id="addons-refresh-all"
                disabled={busy() || addons().length === 0}
                onClick={() => void handleRefreshAll()}
              >
                <IconRefreshFilled size={15} />
                <span>Refresh All</span>
              </button>
            }
          >
            {body()}
          </NuvioScreen>
        }
      >
        {body()}
      </Show>

      <TrackingAddonConsentDialog
        pending={pendingConsent()}
        busy={busy()}
        onDecision={(granted) => void handleConsentDecision(granted)}
      />
    </>
  );
}
