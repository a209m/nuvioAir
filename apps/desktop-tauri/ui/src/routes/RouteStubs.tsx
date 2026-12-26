/* Typed stubs for all remaining 24 concrete AppRoutes + SettingsDestinationRoute + retained Tabs */

import { For, Match, Show, Switch } from "solid-js";
import {
  AccountSyncPanel,
  type AccountSyncPanelProps,
} from "../components/AccountSyncPanel";
import { NuvioChip, NuvioScreen, primitiveStyles, showToast } from "../components/Primitives";
import { t, tp } from "../core/i18nReactive";
import {
  ALL_ROUTE_NAMES,
  router,
  type AppRoute,
  type SettingsDestinationKind,
} from "../core/router";

const SETTINGS_DESTINATIONS: readonly { kind: SettingsDestinationKind; label: string }[] = [
  { kind: "homescreen", label: "Homescreen" },
  { kind: "catalogs", label: "Catalogs" },
  { kind: "meta_screen", label: "Meta Screen" },
  { kind: "continue_watching", label: "Continue Watching" },
  { kind: "account", label: "Account" },
  { kind: "collection_editor", label: "Collection Editor" },
  { kind: "collection_editor_page", label: "Collection Editor Page" },
  { kind: "supporters_contributors", label: "Supporters & Contributors" },
  { kind: "licenses_attributions", label: "Licenses & Attributions" },
  { kind: "page", label: "Settings Page" },
];

export function TabSearchStub(props: { onToggleFullscreen: () => void }) {
  return (
    <NuvioScreen
      title={t("compose_search_discover_title")}
      subtitle="Retained tab — stays mounted with data-screen-active suspension until profileId switches"
      onToggleFullscreen={props.onToggleFullscreen}
    >
      <div style={{ display: "flex", "flex-direction": "column", gap: "14px", "max-width": "680px" }}>
        <input
          type="search"
          aria-label="Search titles"
          placeholder="Search movies, series, cast…"
          style={{
            "min-height": "48px",
            "padding-inline": "16px",
            "border-radius": "var(--radius-xl)",
            border: "1px solid var(--border-strong)",
            background: "var(--surface-elevated)",
            color: "var(--text-primary)",
            "user-select": "text",
          }}
        />
        <div style={{ display: "flex", gap: "8px", "flex-wrap": "wrap" }}>
          <NuvioChip active onClick={() => router.push({ name: "Discover", title: "Discover" })}>
            Open Discover route
          </NuvioChip>
          <NuvioChip onClick={() => router.push({ name: "Catalog", launchId: 201, title: "Popular Movies" })}>
            Open Catalog route
          </NuvioChip>
          <NuvioChip onClick={() => router.push({ name: "Detail", type: "movie", id: "tt0816692", title: "Interstellar" })}>
            Open Detail route
          </NuvioChip>
        </div>
      </div>
    </NuvioScreen>
  );
}

export function TabLibraryStub(props: { onToggleFullscreen: () => void }) {
  return (
    <NuvioScreen
      title={t("library_title")}
      subtitle={`${tp("downloads_titles", 2)} · ${tp("downloads_episodes", 5)}`}
      onToggleFullscreen={props.onToggleFullscreen}
    >
      <div style={{ display: "flex", gap: "8px", "flex-wrap": "wrap" }}>
        <NuvioChip onClick={() => router.push({ name: "Downloads", title: t("compose_settings_root_downloads_title") })}>
          Downloads
        </NuvioChip>
        <NuvioChip onClick={() => router.push({ name: "Calendar", title: t("calendar_title") })}>
          {t("calendar_title")}
        </NuvioChip>
        <NuvioChip onClick={() => router.push({ name: "Collections", title: "Collections" })}>
          Collections
        </NuvioChip>
        <NuvioChip onClick={() => router.push({ name: "FolderDetail", collectionId: "c1", folderId: "f1", title: "Saved Folder" })}>
          FolderDetail
        </NuvioChip>
        <NuvioChip onClick={() => router.push({ name: "Shuffle", title: "Shuffle" })}>
          Shuffle
        </NuvioChip>
      </div>
    </NuvioScreen>
  );
}

function stubMeta(route: AppRoute): { title: string; subtitle: string; summary: string } {
  switch (route.name) {
    case "Detail":
      return {
        title: route.title ?? `Detail: ${route.id}`,
        subtitle: `type=${route.type} · id=${route.id}`,
        summary: "Phase 3 full hero details surface. Draws under vertical bar.",
      };
    case "Stream":
      return {
        title: route.title,
        subtitle: `launchId=${route.launchId} · 160ms fade transition`,
        summary: "Phase 4 virtualized stream picker with 56px blur backdrop.",
      };
    case "Catalog":
      return {
        title: route.title,
        subtitle: `launchId=${route.launchId}${route.subtitle ? ` · ${route.subtitle}` : ""}`,
        summary: "Spatial focus route. Cleared via router dispose callback on pop.",
      };
    case "Discover":
      return {
        title: route.title ?? t("compose_search_discover_title"),
        subtitle: t("discover_all_genres"),
        summary: "Phase 3 Discover catalog/genre/type filter screen.",
      };
    case "PersonDetail":
      return {
        title: route.personName,
        subtitle: `personId=${route.personId} · ${t("person_detail_credits")}`,
        summary: "Phase 3 cast/crew biography & live age credits view.",
      };
    case "EntityBrowse":
      return {
        title: route.entityName,
        subtitle: `kind=${route.entityKind} · id=${route.entityId}`,
        summary: "Spatial focus TMDB network/company browse grid.",
      };
    case "FolderDetail":
      return {
        title: route.title,
        subtitle: `collection=${route.collectionId} · folder=${route.folderId}`,
        summary: "Spatial focus collection folder items view.",
      };
    case "Collections":
      return { title: route.title ?? "Collections", subtitle: "preferredTab=Settings", summary: "Phase 3 custom collections manager." };
    case "Calendar":
      return { title: route.title ?? t("calendar_title"), subtitle: "preferredTab=Library", summary: "Phase 3 Month/Agenda release calendar." };
    case "Shuffle":
      return { title: route.title ?? "Shuffle", subtitle: route.contentId ?? "All series", summary: "Phase 3 96-LRU episode shuffle picker." };
    case "Downloads":
      return { title: route.title ?? t("compose_settings_root_downloads_title"), subtitle: tp("downloads_titles", 0), summary: "Phase 6 resumable HTTP/P2P downloads queue." };
    case "Addons":
      return { title: route.title ?? t("addon_title"), subtitle: "preferredTab=Settings", summary: "Phase 4 Stremio addon manager." };
    case "Plugins":
      return { title: route.title ?? "Plugins", subtitle: "QuickJS sandbox", summary: "Phase 4 plugin repositories & scraper settings." };
    case "MediaServers":
      return { title: route.title ?? "Media Servers", subtitle: "Jellyfin · Emby · Plex · Silo", summary: "Phase 6 self-hosted server connections." };
    case "WatchParty":
      return { title: route.title ?? t("party_title"), subtitle: `code=${route.code ?? "—"}`, summary: "Phase 7 Realtime synced watch party room." };
    case "Auth":
      return { title: route.title ?? "Sign In", subtitle: "Nav hidden", summary: "Phase 2 email/password & offline guest gate." };
    case "DeviceLink":
      return { title: route.title ?? "Device Link", subtitle: "QR & short code", summary: "Phase 2 tv-logins-exchange device link flow." };
    case "ProfileSelection":
      return { title: route.title ?? t("compose_settings_root_switch_profile_title"), subtitle: "Up to 6 profiles", summary: "Phase 2 profile chooser with PIN lock." };
    case "ProfileEdit":
      return { title: route.title ?? "Edit Profile", subtitle: `slot=${route.profileIndex ?? "new"}`, summary: "Phase 2 avatar, background, PIN & permissions editor." };
    case "ServerConfig":
      return { title: route.title ?? "Server Config", subtitle: "/.well-known/nuvio", summary: "Phase 2 official vs self-hosted backend selector." };
    case "Membership":
      return { title: route.title ?? t("community_membership_title"), subtitle: "Supporter entitlements", summary: "Phase 8 membership status & perks." };
    case "Notifications":
      return { title: route.title ?? t("notifications_channel_episode_releases_name"), subtitle: "preferredTab=Settings", summary: "Phase 8 episode release alerts." };
    case "SettingsDestination":
      return {
        title: route.title,
        subtitle: `SettingsDestinationRoute · destination=${route.destination}`,
        summary: "Typed destination leaf scoped to Settings tab.",
      };
    default:
      return { title: route.name, subtitle: "", summary: "" };
  }
}

export function RouteStubView(props: {
  route: Exclude<AppRoute, { name: "Tabs" | "Player" }>;
  onToggleFullscreen: () => void;
  accountPanel?: AccountSyncPanelProps;
}) {
  const meta = () => stubMeta(props.route);

  return (
    <div class={props.route.name === "Stream" ? "nuvio-stream-enter" : undefined}>
      <NuvioScreen
        title={meta().title}
        subtitle={meta().subtitle}
        onBack={() => router.pop()}
        onToggleFullscreen={props.onToggleFullscreen}
        actions={
          <button
            type="button"
            class={primitiveStyles.btnSecondary}
            onClick={() => showToast(`Dispatched action on ${props.route.name}`)}
          >
            Test toast
          </button>
        }
      >
        <Show
          when={
            props.route.name === "SettingsDestination" &&
            props.route.destination === "account" &&
            props.accountPanel
          }
          fallback={
            <div
              class={primitiveStyles.surfaceEdge}
              style={{
                padding: "20px",
                "border-radius": "var(--radius-card)",
                background: "var(--surface-elevated)",
                display: "flex",
                "flex-direction": "column",
                gap: "14px",
                "max-width": "720px",
              }}
            >
              <p class="type-body-medium" style={{ margin: 0, color: "var(--text-secondary)" }}>
                {meta().summary}
              </p>
              <div style={{ display: "flex", gap: "8px", "flex-wrap": "wrap" }}>
                <Show when={props.route.name === "Detail"}>
                  <button
                    type="button"
                    class={primitiveStyles.btnPrimary}
                    onClick={() =>
                      router.push({ name: "Stream", launchId: 301, title: "Streams (160ms fade)" })
                    }
                  >
                    Open Streams (160ms fade)
                  </button>
                </Show>
                <button
                  type="button"
                  class={primitiveStyles.btnSecondary}
                  onClick={() => router.pop()}
                >
                  {t("action_back")}
                </button>
                <button
                  type="button"
                  class={primitiveStyles.btnSecondary}
                  onClick={() => router.selectTab("Home")}
                >
                  Home
                </button>
              </div>
              <Switch>
                <Match when={props.route.name === "SettingsDestination"}>
                  <div style={{ display: "flex", gap: "8px", "flex-wrap": "wrap" }}>
                    <For each={SETTINGS_DESTINATIONS}>
                      {(dest) => (
                        <NuvioChip
                          active={
                            props.route.name === "SettingsDestination" &&
                            props.route.destination === dest.kind
                          }
                          onClick={() =>
                            router.push(
                              {
                                name: "SettingsDestination",
                                preferredTabName: "Settings",
                                destination: dest.kind,
                                title: dest.label,
                              },
                              { launchSingleTop: true },
                            )
                          }
                        >
                          {dest.label}
                        </NuvioChip>
                      )}
                    </For>
                  </div>
                </Match>
              </Switch>
            </div>
          }
        >
          <Show when={props.accountPanel}>
            {(panel) => <AccountSyncPanel {...panel()} />}
          </Show>
        </Show>

        <p class="nuvio-label-xs type-mono" style={{ "margin-top": "18px", color: "var(--text-muted)" }}>
          Registered routes ({ALL_ROUTE_NAMES.length}): {ALL_ROUTE_NAMES.join(" · ")}
        </p>
      </NuvioScreen>
    </div>
  );
}
