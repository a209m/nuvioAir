import { createEffect, createMemo, createSignal, For, onCleanup, onMount, Show } from "solid-js";
import {
  IconAdd,
  IconBack,
  IconBackspace,
  IconHome,
  IconLibrary,
  IconLock,
  IconSearch,
  IconSettings,
} from "../core/icons";
import { t } from "../core/i18nReactive";
import { ipc, isTauriRuntime, protocolUrl } from "../core/ipc";
import { MAX_PROFILES, resolveMediaAssetUrl } from "../core/phase2Helpers";
import { router, type TabName } from "../core/router";
import type { NavBarStyle } from "../core/types";
import styles from "./Shell.module.css";

export interface ProfileEntry {
  index: number;
  name: string;
  colorVar?: string;
  avatarUrl?: string | null;
  pinEnabled?: boolean;
}

interface DesktopHoverSidebarProps {
  activeTab: TabName;
  navBarStyle: NavBarStyle;
  activeProfileIndex: number;
  profiles: readonly ProfileEntry[];
  isHome: boolean;
  drawsUnderVerticalBar: boolean;
  profileStackOpen: boolean;
  onToggleProfileStack: () => void;
  onSelectTab: (tab: TabName) => void;
  onSwitchProfile: (index: number, pinVerified?: boolean) => void;
  onAddProfileRequested?: () => void;
  sidebarRef?: (el: HTMLElement) => void;
}

const TAB_ITEMS: readonly { id: TabName; labelKey: string; icon: () => ReturnType<typeof IconHome> }[] = [
  { id: "Home", labelKey: "compose_nav_home", icon: () => <IconHome class={styles.sidebarIconSvg} /> },
  { id: "Search", labelKey: "compose_nav_search", icon: () => <IconSearch class={styles.sidebarIconSvg} /> },
  { id: "Library", labelKey: "compose_nav_library", icon: () => <IconLibrary class={styles.sidebarIconSvg} /> },
  { id: "Settings", labelKey: "compose_settings_page_root", icon: () => <IconSettings class={styles.sidebarIconSvg} /> },
];

const SIDEBAR_KEYS = ["1", "2", "3", "4", "5", "6", "7", "8", "9", "", "0", "back"] as const;

function readUiScale(): number {
  if (typeof document === "undefined") return 1;
  const raw = parseFloat(getComputedStyle(document.documentElement).getPropertyValue("--ui-scale"));
  return Number.isFinite(raw) && raw > 0 ? raw : 1;
}

function SidebarCompactPinEntry(props: {
  profile: ProfileEntry;
  onVerified: () => void;
  onCancel: () => void;
}) {
  const [pin, setPin] = createSignal("");
  const [error, setError] = createSignal<string | null>(null);
  const [verifying, setVerifying] = createSignal(false);
  let containerRef: HTMLDivElement | undefined;
  let disposed = false;

  onMount(() => {
    containerRef?.focus();
  });
  onCleanup(() => {
    disposed = true;
  });

  const submitDigit = async (digit: string) => {
    if (pin().length >= 4 || verifying()) return;
    setError(null);
    const next = pin() + digit;
    setPin(next);
    if (next.length < 4) return;
    setVerifying(true);
    try {
      if (!isTauriRuntime()) {
        if (!disposed) props.onVerified();
        return;
      }
      const res = await ipc.profileVerifyPin(props.profile.index, next);
      if (disposed) return;
      if (res.unlocked) {
        props.onVerified();
      } else {
        setError(
          res.retry_after_seconds > 0
            ? `Locked. Try again in ${res.retry_after_seconds}s.`
            : "Incorrect PIN.",
        );
        setPin("");
      }
    } catch {
      if (!disposed) {
        setError("Incorrect PIN.");
        setPin("");
      }
    } finally {
      if (!disposed) setVerifying(false);
    }
  };

  const deleteDigit = () => {
    if (pin().length > 0 && !verifying()) {
      setPin((prev) => prev.slice(0, -1));
      setError(null);
    }
  };

  const onKeyDown = (e: KeyboardEvent) => {
    if (/^[0-9]$/.test(e.key)) {
      e.preventDefault();
      void submitDigit(e.key);
    } else if (e.key === "Backspace" || e.key === "Delete") {
      e.preventDefault();
      deleteDigit();
    } else if (e.key === "Escape") {
      e.preventDefault();
      props.onCancel();
    }
  };

  return (
    <div
      ref={(el) => (containerRef = el)}
      class={styles.sidebarPinWrap}
      tabindex={-1}
      onKeyDown={onKeyDown}
    >
      <div class={styles.sidebarPinHeader}>
        <button
          type="button"
          class={styles.sidebarPinBackBtn}
          data-focus-id="pin_cancel"
          aria-label={t("action_back")}
          onClick={props.onCancel}
        >
          <IconBack class={styles.sidebarPinBackIcon} />
        </button>
        <span class={styles.sidebarPinTitle}>
          Enter PIN for {props.profile.name || `Profile ${props.profile.index}`}
        </span>
      </div>

      <div class={styles.sidebarPinDots} aria-label={`${pin().length} of 4 digits entered`}>
        <For each={[0, 1, 2, 3]}>
          {(idx) => (
            <span
              class={`${styles.sidebarPinDot} ${idx < pin().length ? styles.sidebarPinDotFilled : ""}`}
            />
          )}
        </For>
      </div>

      <Show when={error()}>
        {(msg) => (
          <p class={styles.sidebarPinError} role="alert">
            {msg()}
          </p>
        )}
      </Show>

      <div class={styles.sidebarPinKeypad}>
        <For each={SIDEBAR_KEYS}>
          {(key) => {
            if (key === "") return <span class={styles.sidebarPinSpacer} aria-hidden="true" />;
            if (key === "back") {
              return (
                <button
                  type="button"
                  class={styles.sidebarPinKey}
                  data-focus-id="pin_key_backspace"
                  aria-label="Backspace"
                  disabled={verifying()}
                  onClick={deleteDigit}
                >
                  <IconBackspace class={styles.sidebarPinKeyIcon} />
                </button>
              );
            }
            return (
              <button
                type="button"
                class={styles.sidebarPinKey}
                data-focus-id={`pin_key_${key}`}
                disabled={verifying()}
                onClick={() => void submitDigit(key)}
              >
                {key}
              </button>
            );
          }}
        </For>
      </div>
    </div>
  );
}

export function DesktopHoverSidebar(props: DesktopHoverSidebarProps) {
  const [hovered, setHovered] = createSignal(false);
  const [pinProfile, setPinProfile] = createSignal<ProfileEntry | null>(null);
  const [bodyHeight, setBodyHeight] = createSignal(720);
  const [uiScale, setUiScale] = createSignal(1);
  let bodyRef: HTMLDivElement | undefined;

  onMount(() => {
    const syncMetrics = () => {
      setUiScale(readUiScale());
      if (bodyRef) setBodyHeight(bodyRef.clientHeight);
    };
    syncMetrics();
    const ro =
      typeof ResizeObserver !== "undefined" && bodyRef
        ? new ResizeObserver(() => syncMetrics())
        : null;
    if (ro && bodyRef) ro.observe(bodyRef);
    window.addEventListener("resize", syncMetrics);
    onCleanup(() => {
      ro?.disconnect();
      window.removeEventListener("resize", syncMetrics);
    });
  });

  createEffect(() => {
    if (!props.profileStackOpen) {
      setPinProfile(null);
      return;
    }
    const unregister = router.registerBackHandler(() => {
      if (pinProfile()) {
        setPinProfile(null);
      } else {
        props.onToggleProfileStack();
      }
      return true;
    });
    onCleanup(unregister);
  });

  const isExpanded = createMemo(() => {
    if (props.navBarStyle === "expanded") return true;
    if (props.navBarStyle === "compact") return props.profileStackOpen;
    return hovered() || props.profileStackOpen;
  });

  // Exact MainTabsDestination.kt:363-367 backgroundAlpha rule (flat fill, zero blur, zero border)
  const backgroundAlpha = createMemo(() => {
    if (!props.isHome) return 1;
    if (props.navBarStyle === "expanded") return 0;
    return isExpanded() ? 1 : 0;
  });

  const activeProfile = createMemo(
    () =>
      props.profiles.find((p) => p.index === props.activeProfileIndex) ??
      props.profiles[0] ?? { index: 1, name: "Main" },
  );

  const [failedAvatarByProfile, setFailedAvatarByProfile] = createSignal<
    ReadonlyMap<number, string>
  >(new Map());
  const markAvatarFailed = (profileIndex: number, url: string) => {
    setFailedAvatarByProfile((prev) => {
      if (prev.get(profileIndex) === url) return prev;
      const next = new Map(prev);
      next.set(profileIndex, url);
      return next;
    });
  };
  const avatarSrc = (entry: ProfileEntry) => {
    const resolved = resolveMediaAssetUrl(entry.avatarUrl, (path) =>
      protocolUrl("nuvio-asset", path),
    );
    return resolved && failedAvatarByProfile().get(entry.index) !== resolved
      ? resolved
      : null;
  };
  createEffect(() => {
    const current = new Map(
      props.profiles.map((p) => [
        p.index,
        resolveMediaAssetUrl(p.avatarUrl, (path) => protocolUrl("nuvio-asset", path)),
      ]),
    );
    setFailedAvatarByProfile((prev) => {
      if (prev.size === 0) return prev;
      let changed = false;
      const next = new Map(prev);
      for (const [idx, url] of prev) {
        if (current.get(idx) !== url) {
          next.delete(idx);
          changed = true;
        }
      }
      return changed ? next : prev;
    });
  });

  // Exact AppShellComponents.kt:753-773 clamped downward nav offset when profile stack opens
  const navColumnOffsetPx = createMemo(() => {
    if (!props.profileStackOpen) return 0;
    const s = uiScale();
    const profileTopPadding = 18 * s;
    const itemH = 56 * s;
    const rowH = 40 * s;
    const rowGap = 4 * s;
    const stackTopGap = 6 * s;
    const stackNavGap = 12 * s;
    const canAdd = props.profiles.length < MAX_PROFILES;
    const rows = props.profiles.length + (canAdd ? 1 : 0);
    const stackHeight = pinProfile()
      ? 196 * s
      : rows > 0
        ? rowH * rows + rowGap * Math.max(0, rows - 1)
        : 0;
    const profileStackTop = profileTopPadding + itemH + stackTopGap;
    const minNavTop = profileStackTop + stackHeight + stackNavGap;
    const navColumnHeight = itemH * TAB_ITEMS.length;
    const maxH = bodyHeight();
    const centeredNavTop = Math.max(0, (maxH - navColumnHeight) / 2);
    const availableNavOffset = Math.max(0, maxH - navColumnHeight - centeredNavTop);
    return Math.min(availableNavOffset, Math.max(0, minNavTop - centeredNavTop));
  });

  const handleSelectTab = (tab: TabName) => {
    if (props.profileStackOpen) props.onToggleProfileStack();
    props.onSelectTab(tab);
  };

  const handleChooseProfile = (entry: ProfileEntry) => {
    if (entry.index === props.activeProfileIndex) {
      props.onToggleProfileStack();
      return;
    }
    if (entry.pinEnabled) {
      setPinProfile(entry);
      return;
    }
    props.onSwitchProfile(entry.index);
  };

  const handlePinVerified = (entry: ProfileEntry) => {
    setPinProfile(null);
    props.onToggleProfileStack();
    props.onSwitchProfile(entry.index, true);
  };

  const handleAddProfile = () => {
    if (props.profileStackOpen) props.onToggleProfileStack();
    if (props.onAddProfileRequested) {
      props.onAddProfileRequested();
    } else {
      router.push({ name: "ProfileEdit" }, { launchSingleTop: true });
    }
  };

  return (
    <aside
      ref={props.sidebarRef}
      aria-label="Primary navigation"
      data-focus-zone="navigation"
      data-focus-group="sidebar"
      class={`${styles.sidebar} ${isExpanded() ? styles.sidebarExpanded : ""}`}
      style={{
        "background-color":
          backgroundAlpha() >= 1 ? "var(--color-bg)" : "transparent",
      }}
      onPointerEnter={() => setHovered(true)}
      onPointerLeave={() => setHovered(false)}
    >
      <div ref={(el) => (bodyRef = el)} class={styles.sidebarBody}>
        <button
          type="button"
          class={styles.profileTrigger}
          data-focus-id="nav-profile"
          aria-expanded={props.profileStackOpen}
          aria-label={`Profile: ${activeProfile().name}`}
          onClick={props.onToggleProfileStack}
        >
          <span class={styles.profileTriggerAvatarSlot}>
            <span
              class={styles.avatarCircle}
              style={{
                "--avatar-color": activeProfile().colorVar ?? "var(--accent)",
              }}
            >
              <Show
                when={avatarSrc(activeProfile())}
                fallback={activeProfile().name.slice(0, 1).toUpperCase()}
              >
                {(src) => (
                  <img
                    src={src()}
                    alt=""
                    class={styles.avatarImg}
                    onError={() => markAvatarFailed(activeProfile().index, src())}
                  />
                )}
              </Show>
            </span>
          </span>
          <span class={styles.sidebarLabel}>{activeProfile().name}</span>
        </button>

        <Show when={props.profileStackOpen}>
          <div class={styles.profileStack} role="menu" aria-label="Switch profile">
            <Show
              when={pinProfile()}
              fallback={
                <>
                  <For each={props.profiles}>
                    {(p) => {
                      const isActive = () => p.index === props.activeProfileIndex;
                      return (
                        <button
                          type="button"
                          role="menuitem"
                          data-focus-id={`nav-profile-${p.index}`}
                          class={`${styles.profileRow} ${isActive() ? styles.profileRowActive : ""}`}
                          onClick={() => handleChooseProfile(p)}
                        >
                          <span class={styles.profileRowAvatarSlot}>
                            <span
                              class={`${styles.avatarCircle} ${styles.profileRowAvatar} ${
                                isActive() ? styles.profileRowAvatarActive : ""
                              }`}
                              style={{ "--avatar-color": p.colorVar ?? "var(--accent)" }}
                            >
                              <Show
                                when={avatarSrc(p)}
                                fallback={p.name.slice(0, 1).toUpperCase()}
                              >
                                {(src) => (
                                  <img
                                    src={src()}
                                    alt=""
                                    class={styles.avatarImg}
                                    onError={() => markAvatarFailed(p.index, src())}
                                  />
                                )}
                              </Show>
                            </span>
                          </span>
                          <span class={styles.profileRowName}>
                            {p.name || `Profile ${p.index}`}
                          </span>
                          <Show when={p.pinEnabled}>
                            <IconLock class={styles.profileRowLock} />
                          </Show>
                        </button>
                      );
                    }}
                  </For>

                  <Show when={props.profiles.length < MAX_PROFILES}>
                    <button
                      type="button"
                      role="menuitem"
                      data-focus-id="profile_switch_add"
                      class={styles.profileRow}
                      onClick={handleAddProfile}
                    >
                      <span class={styles.addProfileAvatarSlot}>
                        <IconAdd class={styles.addProfileIcon} />
                      </span>
                      <span class={styles.profileRowName}>Add Profile</span>
                    </button>
                  </Show>
                </>
              }
            >
              {(target) => (
                <SidebarCompactPinEntry
                  profile={target()}
                  onVerified={() => handlePinVerified(target())}
                  onCancel={() => setPinProfile(null)}
                />
              )}
            </Show>
          </div>
        </Show>

        <nav
          class={styles.navList}
          aria-label="App sections"
          style={{
            transform: `translateY(calc(-50% + ${navColumnOffsetPx()}px))`,
          }}
        >
          <For each={TAB_ITEMS}>
            {(item) => {
              const active = () => props.activeTab === item.id;
              const label = () => t(item.labelKey);
              return (
                <button
                  type="button"
                  data-focus-id={`nav-tab-${item.id}`}
                  aria-current={active() ? "page" : undefined}
                  title={label()}
                  class={`${styles.sidebarItem} ${active() ? styles.sidebarItemActive : ""}`}
                  onClick={() => handleSelectTab(item.id)}
                >
                  <span class={styles.sidebarIconSlot}>{item.icon()}</span>
                  <span class={styles.sidebarLabel}>{label()}</span>
                </button>
              );
            }}
          </For>
        </nav>
      </div>
    </aside>
  );
}
