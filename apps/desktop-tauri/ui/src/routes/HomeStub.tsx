import { createSignal, For, Show } from "solid-js";
import {
  FloatingPrompt,
  LoadingArc,
  NuvioBottomSheet,
  NuvioChip,
  NuvioDialog,
  NuvioMenu,
  PosterZoomActionOverlay,
  primitiveStyles,
  showToast,
  Skeleton,
} from "../components/Primitives";
import { CUSTOM_COLOR_SWATCHES } from "../core/customTheme";
import { IconBrandMark, IconFolder, IconPlay, IconSparkle } from "../core/icons";
import { t, tp } from "../core/i18nReactive";
import { ipc, normalizeError, protocolUrl } from "../core/ipc";
import { ALL_ROUTE_NAMES, router, type AppRoute } from "../core/router";
import {
  ALL_THEMES,
  type AppIconMetadata,
  type AppIconOption,
  type DesktopNavLayout,
  type LocaleOption,
  type NavBarStyle,
  type RuntimeInfo,
  type SecretStatus,
  type ShellPrefs,
  type ThemeId,
} from "../core/types";
import styles from "./HomeStub.module.css";

interface HomeStubProps {
  runtime: RuntimeInfo | null;
  theme: ThemeId;
  amoled: boolean;
  customGradient: [string, string, string];
  localeCode: string;
  isRtl: boolean;
  locales: readonly LocaleOption[];
  shellPrefs: ShellPrefs;
  activeIcon: AppIconOption;
  icons: readonly AppIconMetadata[];
  activeProfileIndex: number;
  mediaPath: string;
  isFullscreen: boolean;
  error: string | null;
  onMediaPathChange: (val: string) => void;
  onPickMedia: () => void;
  onLaunchPlayer: (path: string) => void;
  onToggleFullscreen: () => void;
  onSelectTheme: (theme: ThemeId) => void;
  onToggleAmoled: () => void;
  onCustomGradientChange: (colors: [string, string, string]) => void;
  onSelectLocale: (code: string) => void;
  onUpdateShellPrefs: (patch: Partial<ShellPrefs>) => void;
  onSelectIcon: (key: AppIconOption) => void;
  onReplaySplash: () => void;
  onWipeData: () => void;
}

const ROUTE_SAMPLE: Record<AppRoute["name"], AppRoute> = {
  Tabs: { name: "Tabs", tab: "Home" },
  Detail: { name: "Detail", type: "movie", id: "tt1375666", title: "Sample Detail" },
  Stream: { name: "Stream", launchId: 101, title: "Streams (160ms fade)" },
  Player: { name: "Player", launchId: 102, title: "Transparent Player" },
  Catalog: { name: "Catalog", launchId: 103, title: "Featured Catalog", subtitle: "Cinemeta" },
  Discover: { name: "Discover", title: "Discover" },
  PersonDetail: { name: "PersonDetail", personId: 525, personName: "Sample Person" },
  EntityBrowse: { name: "EntityBrowse", entityKind: "network", entityId: 49, entityName: "HBO" },
  FolderDetail: { name: "FolderDetail", collectionId: "c1", folderId: "f1", title: "Watchlist" },
  Collections: { name: "Collections", title: "Collections" },
  Calendar: { name: "Calendar", title: "Calendar" },
  Shuffle: { name: "Shuffle", title: "Shuffle" },
  Downloads: { name: "Downloads", title: "Downloads" },
  Addons: { name: "Addons", title: "Addons" },
  Plugins: { name: "Plugins", title: "Plugins" },
  MediaServers: { name: "MediaServers", title: "Media Servers" },
  WatchParty: { name: "WatchParty", code: "DEMO42", title: "Watch Party" },
  Auth: { name: "Auth", title: "Sign In" },
  DeviceLink: { name: "DeviceLink", title: "Device Link" },
  ProfileSelection: { name: "ProfileSelection", title: "Profiles" },
  ProfileEdit: { name: "ProfileEdit", profileIndex: 1, title: "Edit Profile" },
  ServerConfig: { name: "ServerConfig", title: "Server Config" },
  Membership: { name: "Membership", title: "Membership" },
  Notifications: { name: "Notifications", title: "Notifications" },
  SettingsDestination: {
    name: "SettingsDestination",
    preferredTabName: "Settings",
    destination: "homescreen",
    title: "Homescreen Settings",
  },
};

export function HomeStub(props: HomeStubProps) {
  const [dialogOpen, setDialogOpen] = createSignal(false);
  const [sheetOpen, setSheetOpen] = createSignal(false);
  const [promptOpen, setPromptOpen] = createSignal(false);
  const [zoomOpen, setZoomOpen] = createSignal(false);
  const [wipeOpen, setWipeOpen] = createSignal(false);
  const [secretKey, setSecretKey] = createSignal("p1:provider:tmdb_api_key");
  const [secretInput, setSecretInput] = createSignal("");
  const [secretStatus, setSecretStatus] = createSignal<SecretStatus | null>(null);
  const [vaultError, setVaultError] = createSignal<string | null>(null);
  const [activeStopIdx, setActiveStopIdx] = createSignal<0 | 1 | 2>(1);
  const [menuValue, setMenuValue] = createSignal("adaptive");

  const info = () => props.runtime;

  const saveSecret = async () => {
    setVaultError(null);
    const val = secretInput().trim();
    if (!val) {
      setVaultError("Enter a test secret value first.");
      return;
    }
    try {
      const status = await ipc.setSecret(secretKey().trim(), val);
      setSecretStatus(status);
      setSecretInput("");
      showToast("Secret saved to OS keyring");
    } catch (err) {
      setVaultError(normalizeError(err));
    }
  };

  const checkSecret = async () => {
    setVaultError(null);
    try {
      const status = await ipc.hasSecret(secretKey().trim());
      setSecretStatus(status);
    } catch (err) {
      setVaultError(normalizeError(err));
    }
  };

  const clearSecret = async () => {
    setVaultError(null);
    try {
      const status = await ipc.clearSecret(secretKey().trim());
      setSecretStatus(status);
      showToast("Secret cleared from OS keyring");
    } catch (err) {
      setVaultError(normalizeError(err));
    }
  };

  return (
    <div class={styles.homeWrap}>
      {/* Hero header with Perlin feather-artwork mask */}
      <section class={styles.heroBand}>
        <div class={`${styles.heroArt} feather-artwork`} aria-hidden="true" />
        <div class={styles.heroFadeTop} aria-hidden="true" />
        <div class={styles.heroFadeSide} aria-hidden="true" />

        <div class={styles.heroContent}>
          <div class={styles.heroLead}>
            <div class={styles.brandLine}>
              <IconBrandMark size={26} />
              <span class="type-title-large">{t("app_brand_name")}Air</span>
              <span class={styles.statusPill}>
                <span class={`${styles.dot} ${info()?.libmpv.loaded ? styles.dotOk : ""}`} />
                {info()?.libmpv.loaded
                  ? `libmpv ${info()!.libmpv.api_version ?? "ready"}`
                  : info()
                    ? "libmpv missing"
                    : "Probing runtime…"}
              </span>
              <span class={styles.statusPill}>
                {props.localeCode} · {props.isRtl ? "RTL" : "LTR"}
              </span>
            </div>

            <h1 class="type-display-large">Phase 1 shell workbench</h1>
            <p class={`type-body-large ${styles.heroSubtitle}`}>
              Live verification surface for all 13 dark palettes, AMOLED #000000, logical-px scaling,
              RTL mirroring, JellyNav analytical springs, single-template Lottie splash, keyring
              secrets, 25 routes, and transparent libmpv compositing.
            </p>

            <div class={styles.btnRow}>
              <NuvioChip active focusId="home-replay-splash" onClick={props.onReplaySplash}>
                <IconSparkle size={14} />
                Replay splash
              </NuvioChip>
              <NuvioChip focusId="home-toggle-fs" onClick={props.onToggleFullscreen}>
                {props.isFullscreen ? "Exit fullscreen" : "Fullscreen (F11)"}
              </NuvioChip>
              <NuvioChip
                focusId="home-demo-plural"
                onClick={() => showToast(`${tp("details_season_count", 1)} · ${tp("details_season_count", 4)}`)}
              >
                Test plurals
              </NuvioChip>
            </div>
          </div>

          <div class={`${styles.launcherCard} ${primitiveStyles.surfaceEdge}`}>
            <span class="nuvio-label-sm" style={{ color: "var(--text-muted)" }}>
              Transparent player launcher
            </span>
            <div class={styles.inputRow}>
              <input
                type="text"
                class={styles.textInput}
                placeholder="Local file path or stream URL"
                value={props.mediaPath}
                onInput={(e) => props.onMediaPathChange(e.currentTarget.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && props.mediaPath.trim()) {
                    props.onLaunchPlayer(props.mediaPath);
                  }
                }}
              />
              <button
                type="button"
                class={primitiveStyles.btnSecondary}
                data-focus-id="home-pick-media"
                onClick={props.onPickMedia}
              >
                <IconFolder size={16} />
                Browse
              </button>
            </div>
            <div class={styles.btnRow}>
              <button
                type="button"
                class={primitiveStyles.btnPrimary}
                data-focus-id="home-launch-player"
                disabled={!props.mediaPath.trim()}
                onClick={() => props.onLaunchPlayer(props.mediaPath)}
              >
                <IconPlay size={16} />
                Launch Transparent Player
              </button>
            </div>
            <Show when={props.error}>
              {(msg) => (
                <div class={styles.errorBox} role="alert">
                  {msg()}
                </div>
              )}
            </Show>
          </div>
        </div>
      </section>

      {/* Live Rust Runtime Strip (real values or "—", zero fabricated numbers) */}
      <section class={styles.runtimeStrip} aria-label="Runtime diagnostics">
        <div class={styles.metricCell}>
          <span class={styles.metricKey}>OS / Arch</span>
          <span class={styles.metricVal}>
            {info() ? `${info()!.os} / ${info()!.arch}` : "—"}
          </span>
        </div>
        <div class={styles.metricCell}>
          <span class={styles.metricKey}>Video host</span>
          <span class={styles.metricVal}>{info()?.video_host_mode ?? "—"}</span>
        </div>
        <div class={styles.metricCell}>
          <span class={styles.metricKey}>GPU path</span>
          <span class={styles.metricVal}>{info()?.gpu_summary ?? "—"}</span>
        </div>
        <div class={styles.metricCell}>
          <span class={styles.metricKey}>RAM / Tier</span>
          <span class={styles.metricVal}>
            {info()
              ? `${info()!.ram_total_gib != null ? `${info()!.ram_total_gib!.toFixed(1)} GiB` : "unknown"} · ${info()!.ram_tier}`
              : "—"}
          </span>
        </div>
        <div class={styles.metricCell}>
          <span class={styles.metricKey}>Demuxer</span>
          <span class={styles.metricVal}>
            {info()
              ? `${info()!.demuxer_budget.max_bytes_mib}/${info()!.demuxer_budget.max_back_bytes_mib} MiB`
              : "—"}
          </span>
        </div>
        <div class={styles.metricCell}>
          <span class={styles.metricKey}>Startup IPC</span>
          <span class={styles.metricVal}>
            {info()?.startup_ms != null ? `${info()!.startup_ms!.toFixed(1)} ms` : "—"}
          </span>
        </div>
      </section>

      {/* 2-Column Interactive Workbench */}
      <div class={styles.workbenchGrid}>
        {/* Left Column: Palettes, Locale/RTL, Shell & Icons */}
        <div class={styles.column}>
          <section class={`${styles.panel} ${primitiveStyles.surfaceEdge}`}>
            <div class={styles.panelHead}>
              <h2 class="type-title-large">Palettes & AMOLED</h2>
              <NuvioChip
                active={props.amoled}
                focusId="home-amoled"
                onClick={props.onToggleAmoled}
              >
                AMOLED #000000
              </NuvioChip>
            </div>

            <div class={styles.paletteGrid} data-focus-group="palettes">
              <For each={ALL_THEMES}>
                {(item) => (
                  <button
                    type="button"
                    data-focus-id={`theme-${item.id}`}
                    aria-pressed={props.theme === item.id}
                    class={`${styles.paletteBtn} ${
                      props.theme === item.id ? styles.paletteBtnActive : ""
                    }`}
                    onClick={() => props.onSelectTheme(item.id)}
                  >
                    <span
                      class={styles.paletteDot}
                      style={{ background: item.gradient ? `linear-gradient(135deg, ${item.gradient.join(",")})` : item.swatch }}
                    />
                    <span>{item.label}</span>
                  </button>
                )}
              </For>
            </div>

            <div style={{ display: "flex", "flex-direction": "column", gap: "8px" }}>
              <span class="nuvio-label-sm" style={{ color: "var(--text-muted)" }}>
                {t("custom_theme_title")} (3-stop)
              </span>
              <div class={styles.customStops}>
                <For each={[0, 1, 2] as const}>
                  {(idx) => (
                    <label class={styles.stopField}>
                      <span class="nuvio-label-xs" style={{ color: "var(--text-muted)" }}>
                        Stop {idx + 1} · {props.customGradient[idx]}
                      </span>
                      <input
                        type="color"
                        class={styles.colorPicker}
                        value={props.customGradient[idx]}
                        onFocus={() => setActiveStopIdx(idx)}
                        onInput={(e) => {
                          const next: [string, string, string] = [...props.customGradient];
                          next[idx] = e.currentTarget.value.toUpperCase();
                          props.onCustomGradientChange(next);
                        }}
                      />
                    </label>
                  )}
                </For>
              </div>
              <div class={styles.swatchRow} aria-label="Preset swatches">
                <For each={CUSTOM_COLOR_SWATCHES}>
                  {(hex) => (
                    <button
                      type="button"
                      class={styles.miniSwatch}
                      title={`Set Stop ${activeStopIdx() + 1} to ${hex}`}
                      aria-label={`Set Stop ${activeStopIdx() + 1} to ${hex}`}
                      style={{ background: hex }}
                      onClick={() => {
                        const next: [string, string, string] = [...props.customGradient];
                        next[activeStopIdx()] = hex;
                        props.onCustomGradientChange(next);
                      }}
                    />
                  )}
                </For>
              </div>
            </div>
          </section>

          <section class={`${styles.panel} ${primitiveStyles.surfaceEdge}`}>
            <div class={styles.panelHead}>
              <h2 class="type-title-large">Localization & live RTL</h2>
              <span class="nuvio-label-xs type-mono" style={{ color: "var(--text-muted)" }}>
                {props.locales.length} locales
              </span>
            </div>
            <div class={styles.btnRow}>
              <select
                class={styles.selectInput}
                aria-label="Language"
                value={props.localeCode}
                onChange={(e) => props.onSelectLocale(e.currentTarget.value)}
              >
                <For each={props.locales}>
                  {(loc) => (
                    <option value={loc.code}>
                      {loc.label}
                      {loc.is_rtl ? " [RTL]" : ""}
                    </option>
                  )}
                </For>
              </select>
              <NuvioChip active={props.localeCode === "en"} onClick={() => props.onSelectLocale("en")}>
                EN
              </NuvioChip>
              <NuvioChip active={props.localeCode === "ar"} onClick={() => props.onSelectLocale("ar")}>
                AR (RTL)
              </NuvioChip>
              <NuvioChip active={props.localeCode === "he"} onClick={() => props.onSelectLocale("he")}>
                HE (RTL)
              </NuvioChip>
              <NuvioChip active={props.localeCode === "ur"} onClick={() => props.onSelectLocale("ur")}>
                UR (RTL)
              </NuvioChip>
            </div>
            <p class="nuvio-body-sm" style={{ margin: 0, color: "var(--text-muted)" }}>
              Flipping to ar/he/ur mirrors the shell live via logical CSS properties while keeping
              PlayerOverlay pinned dir="ltr". Protocol preview:{" "}
              <span class="type-mono">{protocolUrl("nuvio-img", "sample", info()?.os)}</span>
            </p>
          </section>

          <section class={`${styles.panel} ${primitiveStyles.surfaceEdge}`}>
            <div class={styles.panelHead}>
              <h2 class="type-title-large">Shell chrome & app icons</h2>
            </div>

            <div class={styles.btnRow}>
              <span class="nuvio-label-xs" style={{ color: "var(--text-muted)" }}>Layout:</span>
              <For each={["sidebar", "top_bar"] as DesktopNavLayout[]}>
                {(layout) => (
                  <NuvioChip
                    active={props.shellPrefs.layout_mode === layout}
                    onClick={() => props.onUpdateShellPrefs({ layout_mode: layout })}
                  >
                    {layout}
                  </NuvioChip>
                )}
              </For>
              <span class="nuvio-label-xs" style={{ color: "var(--text-muted)" }}>Style:</span>
              <For each={["adaptive", "expanded", "compact"] as NavBarStyle[]}>
                {(style) => (
                  <NuvioChip
                    active={props.shellPrefs.nav_bar_style === style}
                    onClick={() => props.onUpdateShellPrefs({ nav_bar_style: style })}
                  >
                    {style}
                  </NuvioChip>
                )}
              </For>
            </div>

            <div class={styles.btnRow}>
              <NuvioChip
                active={props.shellPrefs.close_to_tray}
                onClick={() =>
                  props.onUpdateShellPrefs({ close_to_tray: !props.shellPrefs.close_to_tray })
                }
              >
                Close to tray: {props.shellPrefs.close_to_tray ? "ON" : "OFF"}
              </NuvioChip>
              <NuvioChip
                active={props.shellPrefs.controller_enabled}
                onClick={() =>
                  props.onUpdateShellPrefs({
                    controller_enabled: !props.shellPrefs.controller_enabled,
                  })
                }
              >
                Gamepad: {props.shellPrefs.controller_enabled ? "ON" : "OFF"}
              </NuvioChip>
              <NuvioChip
                active={props.shellPrefs.controller_sound}
                onClick={() =>
                  props.onUpdateShellPrefs({
                    controller_sound: !props.shellPrefs.controller_sound,
                  })
                }
              >
                SFX: {props.shellPrefs.controller_sound ? "ON" : "OFF"}
              </NuvioChip>
            </div>

            <div class={styles.iconGrid}>
              <For each={props.icons}>
                {(icon) => (
                  <button
                    type="button"
                    aria-pressed={props.activeIcon === icon.key}
                    class={`${styles.paletteBtn} ${
                      props.activeIcon === icon.key ? styles.paletteBtnActive : ""
                    }`}
                    onClick={() => props.onSelectIcon(icon.key)}
                  >
                    <span>{icon.display_name}</span>
                  </button>
                )}
              </For>
            </div>
          </section>
        </div>

        {/* Right Column: Primitives, Secret Vault, 25-Route Explorer */}
        <div class={styles.column}>
          <section class={`${styles.panel} ${primitiveStyles.surfaceEdge}`}>
            <div class={styles.panelHead}>
              <h2 class="type-title-large">Primitives & motion</h2>
              <LoadingArc size={22} />
            </div>

            <div class={styles.btnRow}>
              <NuvioChip focusId="demo-dialog" onClick={() => setDialogOpen(true)}>
                Dialog (28px)
              </NuvioChip>
              <NuvioChip focusId="demo-sheet" onClick={() => setSheetOpen(true)}>
                BottomSheet (28px)
              </NuvioChip>
              <NuvioChip focusId="demo-zoom" onClick={() => setZoomOpen(true)}>
                PosterZoom + Ash Burn
              </NuvioChip>
              <NuvioChip focusId="demo-toast" onClick={() => showToast("NuvioToastHost active (2500ms)")}>
                Toast
              </NuvioChip>
              <NuvioChip focusId="demo-prompt" onClick={() => setPromptOpen(true)}>
                Resume prompt (15s)
              </NuvioChip>
              <NuvioMenu
                triggerLabel={`Menu: ${menuValue()}`}
                selected={menuValue()}
                options={[
                  { value: "adaptive", label: "Adaptive" },
                  { value: "expanded", label: "Expanded" },
                  { value: "compact", label: "Compact" },
                ]}
                onSelect={(val) => {
                  setMenuValue(val);
                  showToast(`Menu selected: ${val}`);
                }}
              />
            </div>

            <div class={styles.posterRow} data-focus-group="home-posters">
              <For each={["Preview A", "Preview B", "Preview C"]}>
                {(title, i) => (
                  <button
                    type="button"
                    data-focus-id={`home-poster-${i()}`}
                    class={styles.posterTile}
                    onClick={() => setZoomOpen(true)}
                  >
                    <span class="nuvio-label-xs" style={{ opacity: 0.8 }}>
                      2:3 Poster
                    </span>
                    <span class="type-label-large">{title}</span>
                  </button>
                )}
              </For>
            </div>

            <div style={{ display: "grid", gap: "8px" }}>
              <Skeleton height="12px" width="72%" />
              <Skeleton height="12px" width="46%" />
            </div>
          </section>

          <section class={`${styles.panel} ${primitiveStyles.surfaceEdge}`}>
            <div class={styles.panelHead}>
              <h2 class="type-title-large">OS keyring vault demo</h2>
              <span class="nuvio-label-xs" style={{ color: "var(--text-muted)" }}>
                masked hint only
              </span>
            </div>

            <input
              type="text"
              class={styles.textInput}
              aria-label="Secret key"
              value={secretKey()}
              onInput={(e) => setSecretKey(e.currentTarget.value)}
            />
            <div class={styles.inputRow}>
              <input
                type="password"
                class={styles.textInput}
                placeholder="Enter test secret (never stored in SQLite)"
                value={secretInput()}
                onInput={(e) => setSecretInput(e.currentTarget.value)}
              />
              <button type="button" class={primitiveStyles.btnPrimary} onClick={() => void saveSecret()}>
                Save
              </button>
            </div>
            <div class={styles.btnRow}>
              <button type="button" class={primitiveStyles.btnSecondary} onClick={() => void checkSecret()}>
                Check status
              </button>
              <button type="button" class={primitiveStyles.btnSecondary} onClick={() => void clearSecret()}>
                Clear key
              </button>
              <button
                type="button"
                class={primitiveStyles.btnDanger}
                onClick={() => setWipeOpen(true)}
              >
                Wipe local data
              </button>
            </div>
            <Show when={secretStatus()}>
              {(st) => (
                <div class={styles.vaultBadge}>
                  key={st().key} · has_secret={String(st().has_secret)} · hint={st().hint ?? "none"}
                </div>
              )}
            </Show>
            <Show when={vaultError()}>
              {(msg) => <div class={styles.errorBox}>{msg()}</div>}
            </Show>
          </section>

          <section class={`${styles.panel} ${primitiveStyles.surfaceEdge}`}>
            <div class={styles.panelHead}>
              <h2 class="type-title-large">25 routes + SettingsDestination</h2>
              <span class="nuvio-label-xs type-mono" style={{ color: "var(--text-muted)" }}>
                {ALL_ROUTE_NAMES.length} total
              </span>
            </div>
            <div class={styles.routeGrid} data-focus-group="route-grid">
              <For each={ALL_ROUTE_NAMES}>
                {(name) => (
                  <NuvioChip
                    focusId={`route-${name}`}
                    onClick={() => {
                      if (name === "Player") {
                        props.onLaunchPlayer(props.mediaPath || "demo://sample.mkv");
                      } else {
                        router.push(ROUTE_SAMPLE[name], { launchSingleTop: true });
                      }
                    }}
                  >
                    {name}
                  </NuvioChip>
                )}
              </For>
            </div>
          </section>
        </div>
      </div>

      {/* Overlays */}
      <NuvioDialog
        open={dialogOpen()}
        title="NuvioDialog (28px)"
        onClose={() => setDialogOpen(false)}
        actions={
          <>
            <button
              type="button"
              class={primitiveStyles.btnSecondary}
              onClick={() => setDialogOpen(false)}
            >
              {t("action_cancel")}
            </button>
            <button
              type="button"
              class={primitiveStyles.btnPrimary}
              onClick={() => {
                showToast("Dialog confirmed");
                setDialogOpen(false);
              }}
            >
              {t("action_ok")}
            </button>
          </>
        }
      >
        <p class="type-body-medium" style={{ margin: 0, color: "var(--text-secondary)" }}>
          Registered on the unified LIFO Escape / mouse-Back stack (300ms debounce).
          ProfileMeshBackground pauses automatically while this overlay is open.
        </p>
      </NuvioDialog>

      <NuvioBottomSheet
        open={sheetOpen()}
        title="Bottom sheet actions"
        onClose={() => setSheetOpen(false)}
        actions={[
          {
            id: "play",
            label: t("action_play"),
            description: "Open transparent player route",
            icon: <IconPlay size={16} />,
            onSelect: () => {
              if (props.mediaPath.trim()) props.onLaunchPlayer(props.mediaPath);
              else showToast("Pick a local file first");
            },
          },
          {
            id: "addons",
            label: t("addon_title"),
            description: "Navigate to Addons stub",
            onSelect: () => router.push({ name: "Addons" }),
          },
          {
            id: "settings",
            label: "SettingsDestination",
            description: "Open Homescreen settings destination",
            onSelect: () => router.push(ROUTE_SAMPLE.SettingsDestination),
          },
        ]}
      />

      <PosterZoomActionOverlay
        open={zoomOpen()}
        title="Preview Poster"
        subtitle="36px blur · 0.45 scrim"
        onClose={() => setZoomOpen(false)}
        onRemove={() => showToast("Ash disintegration complete")}
      />

      <FloatingPrompt
        open={promptOpen()}
        title="Resume playback"
        subtitle="Auto-dismisses after 15s"
        progress={0.62}
        onPlay={() => {
          setPromptOpen(false);
          if (props.mediaPath.trim()) props.onLaunchPlayer(props.mediaPath);
          else showToast("Select a file to resume");
        }}
        onDismiss={() => setPromptOpen(false)}
      />

      <NuvioDialog
        open={wipeOpen()}
        title="Wipe local data?"
        onClose={() => setWipeOpen(false)}
        actions={
          <>
            <button
              type="button"
              class={primitiveStyles.btnSecondary}
              onClick={() => setWipeOpen(false)}
            >
              {t("action_cancel")}
            </button>
            <button
              type="button"
              class={primitiveStyles.btnDanger}
              onClick={() => {
                setWipeOpen(false);
                props.onWipeData();
              }}
            >
              {t("action_delete")}
            </button>
          </>
        }
      >
        <p class="type-body-medium" style={{ margin: 0, color: "var(--text-secondary)" }}>
          Clears SQLite state, local caches, and OS keyring entries created by nuvioAir. This action
          cannot be undone.
        </p>
      </NuvioDialog>
    </div>
  );
}
