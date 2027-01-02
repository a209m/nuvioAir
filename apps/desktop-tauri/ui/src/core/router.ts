/* 25 concrete AppRoute variants + SettingsDestinationRoute + LIFO Escape stack (pure TS, testable) */

export type TabName = "Home" | "Search" | "Library" | "Settings";

export const ROOT_TABS: readonly TabName[] = [
  "Home",
  "Search",
  "Library",
  "Settings",
] as const;

export type SettingsDestinationKind =
  | "page"
  | "homescreen"
  | "catalogs"
  | "meta_screen"
  | "continue_watching"
  | "account"
  | "collection_editor"
  | "collection_editor_page"
  | "supporters_contributors"
  | "licenses_attributions";

export interface SettingsDestinationRoute {
  readonly preferredTabName: "Settings";
  readonly destination: SettingsDestinationKind;
  readonly pageName?: string;
  readonly collectionId?: string;
  readonly title: string;
}

export type AppRoute =
  | { name: "Tabs"; tab?: TabName }
  | {
      name: "Detail";
      type: string;
      id: string;
      title?: string;
      episodeFocus?: { videoId: string; seasonNumber?: number; episodeNumber?: number };
    }
  | {
      name: "Stream";
      launchId: number;
      title: string;
      mediaType?: string;
      contentId?: string;
      imdbId?: string;
      videoId?: string;
      season?: number;
      episode?: number;
      backdropUrl?: string;
      logoUrl?: string;
      manualSelection?: boolean;
    }
  | {
      name: "Player";
      launchId: number;
      title: string;
      path?: string;
      mediaType?: string;
      metaId?: string;
      imdbId?: string;
      videoId?: string;
      season?: number;
      episode?: number;
      filename?: string;
      videoSizeBytes?: number;
      backdropUrl?: string;
      logoUrl?: string;
    }
  | {
      name: "Catalog";
      launchId: number;
      title: string;
      subtitle?: string;
      target?: unknown;
      landscape?: boolean;
    }
  | { name: "Discover"; title?: string; type?: string; catalog?: string }
  | {
      name: "PersonDetail";
      personId: number;
      personName: string;
      personPhoto?: string;
      preferCrew?: boolean;
    }
  | {
      name: "EntityBrowse";
      entityKind: string;
      entityId: number;
      entityName: string;
      sourceType?: string;
    }
  | { name: "FolderDetail"; collectionId: string; folderId: string; title: string }
  | { name: "Collections"; title?: string }
  | { name: "Calendar"; title?: string }
  | { name: "Shuffle"; contentId?: string; title?: string }
  | { name: "Downloads"; title?: string; showId?: string }
  | { name: "Addons"; title?: string; manifestUrl?: string }
  | { name: "Plugins"; title?: string }
  | { name: "MediaServers"; title?: string }
  | { name: "WatchParty"; code?: string; title?: string }
  | { name: "Auth"; title?: string }
  | { name: "DeviceLink"; title?: string }
  | { name: "ProfileSelection"; title?: string }
  | { name: "ProfileEdit"; profileIndex?: number; title?: string }
  | { name: "ServerConfig"; title?: string }
  | { name: "Membership"; title?: string }
  | { name: "Notifications"; title?: string }
  | ({ name: "SettingsDestination" } & SettingsDestinationRoute);

export const ALL_ROUTE_NAMES = [
  "Tabs",
  "Detail",
  "Stream",
  "Player",
  "Catalog",
  "Discover",
  "PersonDetail",
  "EntityBrowse",
  "FolderDetail",
  "Collections",
  "Calendar",
  "Shuffle",
  "Downloads",
  "Addons",
  "Plugins",
  "MediaServers",
  "WatchParty",
  "Auth",
  "DeviceLink",
  "ProfileSelection",
  "ProfileEdit",
  "ServerConfig",
  "Membership",
  "Notifications",
  "SettingsDestination",
] as const satisfies readonly AppRoute["name"][];

export interface RouteEntry {
  key: string;
  route: AppRoute;
  transition: "none" | "stream-fade";
}

export const SPATIAL_ROUTES: ReadonlySet<AppRoute["name"]> = new Set([
  "Tabs",
  "Catalog",
  "FolderDetail",
  "EntityBrowse",
]);

export const ESCAPE_DEBOUNCE_MS = 300;

export function preferredTabForRoute(route: AppRoute): TabName | undefined {
  switch (route.name) {
    case "Downloads":
    case "Calendar":
      return "Library";
    case "Addons":
    case "Plugins":
    case "MediaServers":
    case "WatchParty":
    case "Collections":
    case "Membership":
    case "Notifications":
    case "SettingsDestination":
      return "Settings";
    default:
      return undefined;
  }
}

export function routeDrawsUnderVerticalBar(route: AppRoute, activeTab: TabName): boolean {
  return route.name === "Tabs" && (activeTab === "Home" || activeTab === "Library");
}

export function routeHidesNav(route: AppRoute): boolean {
  return (
    route.name !== "Tabs" &&
    route.name !== "SettingsDestination" &&
    route.name !== "Membership"
  );
}

export function routesEqual(a: AppRoute, b: AppRoute): boolean {
  if (a.name !== b.name) return false;
  switch (a.name) {
    case "Detail":
      return a.type === (b as typeof a).type && a.id === (b as typeof a).id;
    case "Stream":
    case "Player":
    case "Catalog":
      return a.launchId === (b as typeof a).launchId;
    case "PersonDetail":
      return a.personId === (b as typeof a).personId;
    case "EntityBrowse":
      return a.entityKind === (b as typeof a).entityKind && a.entityId === (b as typeof a).entityId;
    case "FolderDetail":
      return a.collectionId === (b as typeof a).collectionId && a.folderId === (b as typeof a).folderId;
    case "SettingsDestination":
      return (
        a.destination === (b as typeof a).destination &&
        a.pageName === (b as typeof a).pageName &&
        a.collectionId === (b as typeof a).collectionId
      );
    case "WatchParty":
      return a.code === (b as typeof a).code;
    case "Addons":
      return a.manifestUrl === (b as typeof a).manifestUrl;
    case "Downloads":
      return a.showId === (b as typeof a).showId;
    default:
      return true;
  }
}

export interface RouterOptions {
  now?: () => number;
  onDispose?: (route: AppRoute) => void;
}

export interface PushOptions {
  launchSingleTop?: boolean;
  popUpTo?: AppRoute["name"];
  inclusive?: boolean;
}

interface BackHandlerEntry {
  id: number;
  handler: () => boolean | void;
}

export interface RouterSnapshot {
  stack: readonly RouteEntry[];
  current: RouteEntry;
  activeTab: TabName;
  visitedTabs: readonly TabName[];
  profileEpoch: number;
}

export function createRouter(options: RouterOptions = {}) {
  const now = options.now ?? (() => Date.now());
  const externalDispose = options.onDispose;

  let seq = 1;
  let backSeq = 1;
  let lastEscapeMs = -Infinity;
  let profileEpoch = 1;
  let activeTab: TabName = "Home";
  let visitedTabs: TabName[] = ["Home"];
  let stack: RouteEntry[] = [{ key: "r-0", route: { name: "Tabs", tab: "Home" }, transition: "none" }];

  const backStack: BackHandlerEntry[] = [];
  const disposeCallbacks = new Set<(route: AppRoute) => void>();
  const listeners = new Set<(snap: RouterSnapshot) => void>();

  const emit = () => {
    const snap = getSnapshot();
    for (const cb of listeners) cb(snap);
  };

  const disposeEntry = (entry: RouteEntry) => {
    externalDispose?.(entry.route);
    for (const cb of disposeCallbacks) cb(entry.route);
  };

  const getSnapshot = (): RouterSnapshot => ({
    stack: [...stack],
    current: stack[stack.length - 1],
    activeTab,
    visitedTabs: [...visitedTabs],
    profileEpoch,
  });

  const markTabVisited = (tab: TabName) => {
    if (!visitedTabs.includes(tab)) {
      visitedTabs = [...visitedTabs, tab];
    }
  };

  const selectTab = (tab: TabName) => {
    activeTab = tab;
    markTabVisited(tab);
    const top = stack[stack.length - 1];
    if (top.route.name !== "Tabs") {
      const removed = stack.slice(1);
      stack = [{ ...stack[0], route: { name: "Tabs", tab } }];
      for (let i = removed.length - 1; i >= 0; i--) disposeEntry(removed[i]);
    } else {
      stack = [...stack.slice(0, -1), { ...top, route: { name: "Tabs", tab } }];
    }
    emit();
  };

  const cycleTab = (delta: 1 | -1) => {
    const idx = ROOT_TABS.indexOf(activeTab);
    const next = ROOT_TABS[(idx + delta + ROOT_TABS.length) % ROOT_TABS.length];
    selectTab(next);
  };

  const push = (route: AppRoute, pushOpts: PushOptions = {}) => {
    if (route.name === "Tabs") {
      selectTab(route.tab ?? activeTab);
      return;
    }

    const pref = preferredTabForRoute(route);
    if (pref) {
      activeTab = pref;
      markTabVisited(pref);
    }

    let nextStack = [...stack];
    const removed: RouteEntry[] = [];

    if (pushOpts.popUpTo) {
      let targetIdx = -1;
      for (let i = nextStack.length - 1; i >= 0; i--) {
        if (nextStack[i].route.name === pushOpts.popUpTo) {
          targetIdx = i;
          break;
        }
      }
      if (targetIdx >= 0) {
        const cutAt = pushOpts.inclusive ? targetIdx : targetIdx + 1;
        removed.push(...nextStack.slice(cutAt));
        nextStack = nextStack.slice(0, Math.max(1, cutAt));
      }
    }

    const top = nextStack[nextStack.length - 1];
    if (pushOpts.launchSingleTop && top && routesEqual(top.route, route)) {
      stack = nextStack;
      for (let i = removed.length - 1; i >= 0; i--) disposeEntry(removed[i]);
      emit();
      return;
    }

    const entry: RouteEntry = {
      key: `r-${seq++}`,
      route,
      transition: route.name === "Stream" ? "stream-fade" : "none",
    };
    nextStack.push(entry);
    stack = nextStack;
    for (let i = removed.length - 1; i >= 0; i--) disposeEntry(removed[i]);
    emit();
  };

  const pop = (expectedKey?: string): boolean => {
    if (stack.length <= 1) return false;
    const top = stack[stack.length - 1];
    // Double-pop guard matching rememberGuardedPopBackStack (a1 §3.5)
    if (expectedKey && top.key !== expectedKey) return false;
    stack = stack.slice(0, -1);
    disposeEntry(top);
    emit();
    return true;
  };

  const registerBackHandler = (handler: () => boolean | void): (() => void) => {
    const entry: BackHandlerEntry = { id: backSeq++, handler };
    backStack.push(entry);
    return () => {
      const idx = backStack.findIndex((item) => item.id === entry.id);
      if (idx >= 0) backStack.splice(idx, 1);
    };
  };

  /** Unified LIFO Escape / mouse-Back dispatcher with 300ms debounce (a1 §3.5, §4.1). */
  const handleBack = (source: "escape" | "mouse" | "gamepad" | "ui" = "escape"): boolean => {
    if (source === "escape") {
      const ts = now();
      if (ts - lastEscapeMs < ESCAPE_DEBOUNCE_MS) return false;
      lastEscapeMs = ts;
    }

    for (let i = backStack.length - 1; i >= 0; i--) {
      const res = backStack[i].handler();
      if (res !== false) return true;
    }

    if (stack.length > 1) {
      return pop();
    }

    if (activeTab !== "Home") {
      selectTab("Home");
      return true;
    }
    return false;
  };

  /** Switches profile, clearing non-root routes & resetting retained tabs (`key(profileId)`). */
  const resetForProfileSwitch = () => {
    const removed = stack.slice(1);
    profileEpoch += 1;
    activeTab = "Home";
    visitedTabs = ["Home"];
    stack = [{ key: `r-${seq++}`, route: { name: "Tabs", tab: "Home" }, transition: "none" }];
    for (let i = removed.length - 1; i >= 0; i--) disposeEntry(removed[i]);
    emit();
  };

  const evictTab = (tab: TabName): boolean => {
    if (tab === activeTab || !visitedTabs.includes(tab)) return false;
    visitedTabs = visitedTabs.filter((t) => t !== tab);
    emit();
    return true;
  };

  const evictInactiveTabs = (): boolean => {
    if (visitedTabs.length <= 1) return false;
    visitedTabs = [activeTab];
    emit();
    return true;
  };

  const onDispose = (cb: (route: AppRoute) => void): (() => void) => {
    disposeCallbacks.add(cb);
    return () => disposeCallbacks.delete(cb);
  };

  const subscribe = (cb: (snap: RouterSnapshot) => void): (() => void) => {
    listeners.add(cb);
    return () => listeners.delete(cb);
  };

  return {
    getSnapshot,
    selectTab,
    cycleTab,
    evictTab,
    evictInactiveTabs,
    push,
    pop,
    registerBackHandler,
    handleBack,
    resetForProfileSwitch,
    onDispose,
    subscribe,
  };
}

export const router = createRouter();
