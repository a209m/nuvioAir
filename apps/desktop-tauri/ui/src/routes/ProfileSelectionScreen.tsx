import { createEffect, createMemo, createSignal, For, onCleanup, onMount, Show } from "solid-js";
import { BrandWordmark } from "../components/BrandWordmark";
import {
  LoadingArc,
  primitiveStyles,
  showToast,
} from "../components/Primitives";
import { ProfileBackgroundBackdrop } from "../components/ProfileBackgroundBackdrop";
import { setOverlayActive } from "../core/focus";
import { t } from "../core/i18n";
import {
  IconAdd,
  IconBack,
  IconBackspace,
  IconEdit,
  IconLock,
  IconUser,
} from "../core/icons";
import { ipc, isTauriRuntime, normalizeError, protocolUrl } from "../core/ipc";
import {
  createPinSessionGuard,
  formatLockoutRemaining,
  getPinLockoutSeconds,
  MAX_PROFILES,
  resolveProfileAvatarUrl,
} from "../core/phase2Helpers";
import { router } from "../core/router";
import type {
  AuthStateDto,
  AvatarCatalogItemDto,
  MemberAccessDto,
  PinVerifyResultDto,
  ProfileBackgroundItemDto,
  ProfileSummary,
} from "../core/types";
import styles from "./ProfileSelectionScreen.module.css";

/* Exact MemberBrandWordmark.kt: theme wordmark + shimmering Supporter / Supporter+ badge */
function MemberBrandWordmark(props: {
  tier: "supporter" | "supporter_plus" | null;
}) {
  const badgeLabel = () => {
    if (props.tier === "supporter_plus") return "Supporter+";
    if (props.tier === "supporter") return "Supporter";
    return null;
  };

  return (
    <div class={styles.memberWordmarkRow}>
      <BrandWordmark class={styles.brandWordmark} />
      <Show when={badgeLabel()}>
        {(label) => (
          <span
            class={`${styles.memberBadge} ${
              props.tier === "supporter_plus"
                ? styles.memberBadgePlus
                : styles.memberBadgeSupporter
            }`}
          >
            {label()}
          </span>
        )}
      </Show>
    </div>
  );
}

/* ---- Exported 4-digit PIN Modal (exact PinEntryDialog.kt — DialogSurface, no title header/Cancel) ---- */
export function PinEntryModal(props: {
  open: boolean;
  sessionKey?: string | number | null;
  title: string;
  profileName: string;
  initialLockoutSeconds?: number;
  allowPasswordReset?: boolean;
  onVerify: (pin: string) => Promise<PinVerifyResultDto>;
  onResetWithPassword?: (accountPassword: string) => Promise<PinVerifyResultDto>;
  onVerified: (pin: string, result: PinVerifyResultDto) => void;
  onClose: () => void;
}) {
  const [pin, setPin] = createSignal("");
  const [verifying, setVerifying] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [lockoutSec, setLockoutSec] = createSignal(0);
  const [resetMode, setResetMode] = createSignal(false);
  const [accountPassword, setAccountPassword] = createSignal("");
  const pinGuard = createPinSessionGuard();
  let containerRef: HTMLDivElement | undefined;
  let lockoutInterval: number | undefined;

  const stopLockoutTimer = () => {
    if (lockoutInterval !== undefined) {
      window.clearInterval(lockoutInterval);
      lockoutInterval = undefined;
    }
  };

  onCleanup(() => {
    pinGuard.dispose();
    stopLockoutTimer();
  });

  const startLockout = (seconds: number) => {
    stopLockoutTimer();
    const initial = Math.max(0, Math.ceil(seconds));
    setLockoutSec(initial);
    if (initial <= 0) return;
    lockoutInterval = window.setInterval(() => {
      setLockoutSec((prev) => {
        if (prev <= 1) {
          stopLockoutTimer();
          return 0;
        }
        return prev - 1;
      });
    }, 1000);
  };

  createEffect(() => {
    const isOpen = props.open;
    void props.sessionKey;
    if (!isOpen) {
      pinGuard.invalidate();
      setVerifying(false);
      stopLockoutTimer();
      return;
    }
    pinGuard.begin();
    setPin("");
    setError(null);
    setVerifying(false);
    setResetMode(false);
    setAccountPassword("");
    startLockout(props.initialLockoutSeconds ?? 0);
    setOverlayActive(true);
    const unregister = router.registerBackHandler(() => {
      props.onClose();
      return true;
    });
    const tid = window.setTimeout(() => containerRef?.focus(), 20);
    onCleanup(() => {
      pinGuard.invalidate();
      setVerifying(false);
      window.clearTimeout(tid);
      unregister();
      setOverlayActive(false);
      stopLockoutTimer();
    });
  });

  const locked = createMemo(() => lockoutSec() > 0);

  const submitPin = async (code: string) => {
    if (verifying() || locked() || !props.open) return;
    const seq = pinGuard.begin();
    setVerifying(true);
    setError(null);
    try {
      const res = await props.onVerify(code);
      if (!pinGuard.isCurrent(seq) || !props.open) return;
      if (res.unlocked) {
        props.onVerified(code, res);
      } else {
        if (res.retry_after_seconds > 0) startLockout(res.retry_after_seconds);
        setError(
          res.message ||
            (res.retry_after_seconds > 0
              ? `Too many attempts. Try again in ${formatLockoutRemaining(res.retry_after_seconds)}.`
              : "Incorrect PIN."),
        );
        setPin("");
      }
    } catch (err) {
      if (!pinGuard.isCurrent(seq) || !props.open) return;
      setError(normalizeError(err));
      setPin("");
    } finally {
      if (pinGuard.isCurrent(seq)) setVerifying(false);
    }
  };

  const pushDigit = (digit: string) => {
    if (verifying() || locked() || resetMode()) return;
    const next = pin();
    if (next.length >= 4) return;
    setError(null);
    const updated = next + digit;
    setPin(updated);
    if (updated.length === 4) {
      void submitPin(updated);
    }
  };

  const popDigit = () => {
    if (verifying() || resetMode()) return;
    setError(null);
    setPin((prev) => prev.slice(0, -1));
  };

  const handleKeyDown = (e: KeyboardEvent) => {
    if (resetMode()) return;
    if (/^[0-9]$/.test(e.key)) {
      e.preventDefault();
      pushDigit(e.key);
    } else if (e.key === "Backspace" || e.key === "Delete") {
      e.preventDefault();
      popDigit();
    } else if (e.key === "Escape") {
      e.preventDefault();
      props.onClose();
    }
  };

  const handlePasswordReset = async (e: Event) => {
    e.preventDefault();
    if (!props.onResetWithPassword || !accountPassword().trim() || verifying() || !props.open) {
      return;
    }
    const seq = pinGuard.begin();
    setVerifying(true);
    setError(null);
    try {
      const res = await props.onResetWithPassword(accountPassword());
      if (!pinGuard.isCurrent(seq) || !props.open) return;
      if (res.unlocked) {
        showToast("PIN lock removed");
        props.onVerified("", res);
      } else {
        setError(res.message || "Could not verify account password.");
      }
    } catch (err) {
      if (!pinGuard.isCurrent(seq) || !props.open) return;
      setError(normalizeError(err));
    } finally {
      if (pinGuard.isCurrent(seq)) setVerifying(false);
    }
  };

  const keys = ["1", "2", "3", "4", "5", "6", "7", "8", "9", "", "0", "back"];

  return (
    <Show when={props.open}>
      <div
        class={styles.pinBackdrop}
        data-focus-zone="overlay"
        onClick={(e) => {
          if (e.target === e.currentTarget) props.onClose();
        }}
      >
        <div
          ref={(el) => (containerRef = el)}
          class={`${styles.pinDialog} nuvio-surface-edge`}
          role="dialog"
          aria-modal="true"
          aria-label={props.title}
          tabindex={-1}
          onKeyDown={handleKeyDown}
        >
          <h2 class={styles.pinHeading}>{props.title}</h2>
          <p class={styles.pinSubtext}>{props.profileName}</p>

          <Show when={locked()}>
            <p class={styles.pinLockout} role="status">
              Locked · retry in {formatLockoutRemaining(lockoutSec())}
            </p>
          </Show>

          <Show
            when={!resetMode()}
            fallback={
              <form class={styles.resetForm} onSubmit={(e) => void handlePasswordReset(e)}>
                <p class={styles.pinSubtext}>
                  Enter your account password to clear this profile's PIN.
                </p>
                <input
                  type="password"
                  class={styles.resetInput}
                  placeholder="Account password"
                  value={accountPassword()}
                  disabled={verifying()}
                  onInput={(e) => {
                    setAccountPassword(e.currentTarget.value);
                    setError(null);
                  }}
                />
                <Show when={error()}>
                  {(msg) => <p class={styles.pinError}>{msg()}</p>}
                </Show>
                <button
                  type="submit"
                  class={primitiveStyles.btnPrimary}
                  disabled={!accountPassword().trim() || verifying()}
                >
                  {verifying() ? "Resetting…" : "Reset PIN"}
                </button>
                <button
                  type="button"
                  class={styles.forgotLink}
                  onClick={() => {
                    setResetMode(false);
                    setError(null);
                  }}
                >
                  Back to PIN keypad
                </button>
              </form>
            }
          >
            <div class={styles.pinDots} aria-label={`${pin().length} of 4 digits entered`}>
              <For each={[0, 1, 2, 3]}>
                {(idx) => {
                  const filled = () => idx < pin().length;
                  return (
                    <span
                      class={`${styles.pinDot} ${filled() ? styles.pinDotFilled : ""} ${
                        error() ? styles.pinDotError : ""
                      }`}
                    />
                  );
                }}
              </For>
            </div>

            <Show when={verifying()}>
              <div class={styles.pinSpinner}>
                <LoadingArc size={20} />
              </div>
            </Show>

            <Show when={error()}>
              {(msg) => (
                <p class={styles.pinError} role="alert">
                  {msg()}
                </p>
              )}
            </Show>

            <div class={styles.keypad}>
              <For each={keys}>
                {(k) => {
                  if (k === "") return <div class={styles.keySpacer} aria-hidden="true" />;
                  if (k === "back") {
                    return (
                      <button
                        type="button"
                        class={styles.keyBtn}
                        aria-label="Backspace"
                        disabled={verifying() || pin().length === 0}
                        onClick={popDigit}
                      >
                        <IconBackspace class={styles.keyBackspaceIcon} />
                      </button>
                    );
                  }
                  return (
                    <button
                      type="button"
                      class={styles.keyBtn}
                      disabled={verifying() || locked()}
                      onClick={() => pushDigit(k)}
                    >
                      {k}
                    </button>
                  );
                }}
              </For>
            </div>

            <Show when={props.allowPasswordReset && props.onResetWithPassword}>
              <button
                type="button"
                class={styles.forgotLink}
                onClick={() => {
                  setResetMode(true);
                  setError(null);
                }}
              >
                Forgot PIN?
              </button>
            </Show>
          </Show>
        </div>
      </div>
    </Show>
  );
}

/* ---- Main Profile Selection Screen ---- */
interface ProfileSelectionScreenProps {
  profiles: readonly ProfileSummary[];
  activeProfileIndex: number | null;
  rememberLastProfile: boolean;
  auth: AuthStateDto;
  startupUnlockProfileIndex: number | null;
  avatarUrlsById?: ReadonlyMap<string, string>;
  avatars?: readonly AvatarCatalogItemDto[];
  backgrounds?: readonly ProfileBackgroundItemDto[];
  memberAccess?: MemberAccessDto;
  onSelectProfile: (profile: ProfileSummary) => void;
  onEditProfile: (profileIndex?: number) => void;
  onRememberLastChange: (enabled: boolean) => Promise<void>;
  onProfilesUpdated: (profiles: ProfileSummary[]) => void;
  onAvatarsLoaded?: (items: AvatarCatalogItemDto[]) => void;
  onClearStartupUnlock: () => void;
  meshPaused?: boolean;
  onBack?: () => void;
}

export function ProfileSelectionScreen(props: ProfileSelectionScreenProps) {
  const [manageMode, setManageMode] = createSignal(false);
  const [pinTarget, setPinTarget] = createSignal<ProfileSummary | null>(null);
  const [pinIntent, setPinIntent] = createSignal<"select" | "edit">("select");
  let verifySnapshot: { profile: ProfileSummary; intent: "select" | "edit" } | null = null;
  const [fetchedMemberAccess, setFetchedMemberAccess] = createSignal<MemberAccessDto | null>(null);
  const [hoveredProfileIndex, setHoveredProfileIndex] = createSignal<number | null>(null);
  const preloadedSet = new Set<number>();

  const resolvedMemberAccess = createMemo<MemberAccessDto | null>(
    () => props.memberAccess ?? fetchedMemberAccess(),
  );
  const resolvedTier = createMemo<"supporter" | "supporter_plus" | null>(
    () => resolvedMemberAccess()?.tier ?? null,
  );
  const avatarsById = createMemo(() => {
    const map = new Map<string, AvatarCatalogItemDto>();
    for (const item of props.avatars ?? []) {
      map.set(item.id, item);
    }
    return map;
  });

  onMount(() => {
    let disposed = false;
    onCleanup(() => {
      disposed = true;
    });
    if (isTauriRuntime()) {
      void ipc
        .profileListAvatars()
        .then((items) => {
          if (!disposed) props.onAvatarsLoaded?.(items);
        })
        .catch(() => {
          // Non-fatal: initials/custom URLs remain usable.
        });
    }
    if (
      !props.memberAccess &&
      isTauriRuntime() &&
      props.auth.status === "authenticated" &&
      !props.auth.is_anonymous
    ) {
      void ipc
        .memberGetAccess()
        .then((res) => {
          if (!disposed) setFetchedMemberAccess(res);
        })
        .catch((err) => {
          console.warn("memberGetAccess failed:", err);
        });
    }
  });

  const canResetWithPassword = createMemo(
    () => props.auth.status === "authenticated" && !props.auth.is_anonymous,
  );

  // Block Escape/Back navigation when gated on a locked startup profile.
  createEffect(() => {
    if (props.onBack) return;
    const unregister = router.registerBackHandler(() => true);
    onCleanup(unregister);
  });

  // Honor startup_routing = Unlock(profile_index)
  createEffect(() => {
    const idx = props.startupUnlockProfileIndex;
    if (idx === null || manageMode()) return;
    const target = props.profiles.find((p) => p.profile_index === idx && p.pin_enabled);
    if (target) {
      setPinIntent("select");
      setPinTarget(target);
      props.onClearStartupUnlock();
    }
  });

  const preloadProfile = (index: number) => {
    if (!isTauriRuntime() || preloadedSet.has(index)) return;
    preloadedSet.add(index);
    void ipc.profilePreload(index).catch(() => {
      preloadedSet.delete(index);
    });
  };

  const handleCardClick = (profile: ProfileSummary) => {
    if (manageMode()) {
      if (profile.pin_enabled) {
        setPinIntent("edit");
        setPinTarget(profile);
        return;
      }
      props.onEditProfile(profile.profile_index);
      return;
    }
    if (
      props.activeProfileIndex !== null &&
      profile.profile_index === props.activeProfileIndex
    ) {
      showToast(
        t(
          "profile_already_active",
          profile.name || t("profile_label_number", profile.profile_index),
        ),
      );
      return;
    }
    if (profile.pin_enabled) {
      setPinIntent("select");
      setPinTarget(profile);
      return;
    }
    props.onSelectProfile(profile);
  };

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
  const avatarSrc = (p: ProfileSummary) => {
    const resolved = resolveProfileAvatarUrl(p, props.avatarUrlsById, (path) =>
      protocolUrl("nuvio-asset", path),
    );
    return resolved && failedAvatarByProfile().get(p.profile_index) !== resolved
      ? resolved
      : null;
  };
  createEffect(() => {
    const current = new Map(
      props.profiles.map((p) => [
        p.profile_index,
        resolveProfileAvatarUrl(p, props.avatarUrlsById, (path) =>
          protocolUrl("nuvio-asset", path),
        ),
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

  // Add card visible ONLY in Edit/Manage mode (ProfileSelectionScreen.kt:211)
  const showAddCard = createMemo(
    () => manageMode() && props.profiles.length < MAX_PROFILES,
  );

  const backdropProfile = createMemo(() => {
    const hovered = hoveredProfileIndex();
    if (hovered !== null) {
      const found = props.profiles.find((p) => p.profile_index === hovered);
      if (found) return found;
    }
    if (props.activeProfileIndex !== null) {
      const active = props.profiles.find((p) => p.profile_index === props.activeProfileIndex);
      if (active) return active;
    }
    return props.profiles[0] ?? null;
  });

  const backdropColorOverride = createMemo(() => {
    const hovered = hoveredProfileIndex();
    if (hovered === null) return null;
    const found = props.profiles.find((p) => p.profile_index === hovered);
    if (!found) return null;
    const av = found.avatar_id ? avatarsById().get(found.avatar_id) : undefined;
    return (!found.avatar_url && av?.bg_color) || found.avatar_color_hex;
  });

  return (
    <div class={styles.page} data-focus-group="profile-selection">
      <ProfileBackgroundBackdrop
        profile={backdropProfile()}
        colorOverride={backdropColorOverride()}
        memberAccess={resolvedMemberAccess()}
        backgrounds={props.backgrounds}
        paused={props.meshPaused}
      />

      <Show when={props.onBack}>
        <button
          type="button"
          class={`${primitiveStyles.iconActionBtn} ${styles.backBtn}`}
          data-focus-id="profiles-back"
          aria-label={t("action_back")}
          onClick={props.onBack}
        >
          <IconBack size={22} />
        </button>
      </Show>

      <div class={styles.center}>
        <MemberBrandWordmark tier={resolvedTier()} />

        <h1 class={styles.heading}>{t("profile_who_is_watching")}</h1>

        <div class={styles.gridScroll}>
          <div class={styles.grid}>
            <For each={props.profiles}>
              {(p, idx) => {
                const imgUrl = () => avatarSrc(p);
                const catalogAvatar = () =>
                  !p.avatar_url && p.avatar_id ? avatarsById().get(p.avatar_id) : undefined;
                const isCustomUrl = () => Boolean(p.avatar_url?.trim());
                const circleBgColor = () =>
                  catalogAvatar()?.bg_color || p.avatar_color_hex;
                return (
                  <button
                    type="button"
                    class={styles.card}
                    data-focus-id={`profile-card-${p.profile_index}`}
                    style={{
                      "--avatar-color": circleBgColor(),
                      "--card-delay": `${idx() * 80 + 150}ms`,
                    }}
                    onPointerEnter={() => {
                      setHoveredProfileIndex(p.profile_index);
                      preloadProfile(p.profile_index);
                    }}
                    onPointerLeave={() => {
                      setHoveredProfileIndex((cur) =>
                        cur === p.profile_index ? null : cur,
                      );
                    }}
                    onFocus={() => {
                      setHoveredProfileIndex(p.profile_index);
                      preloadProfile(p.profile_index);
                    }}
                    onBlur={() => {
                      setHoveredProfileIndex((cur) =>
                        cur === p.profile_index ? null : cur,
                      );
                    }}
                    onClick={() => handleCardClick(p)}
                  >
                    <div class={styles.avatarWrap}>
                      <Show when={imgUrl()}>
                        <span class={styles.avatarHalo} aria-hidden="true" />
                      </Show>
                      <div
                        class={`${styles.avatarCircle} ${
                          imgUrl()
                            ? isCustomUrl()
                              ? styles.avatarCircleCustomImage
                              : styles.avatarCircleImage
                            : ""
                        }`}
                      >
                        <Show
                          when={imgUrl()}
                          fallback={
                            p.name.trim() ? (
                              <span>{p.name.trim().slice(0, 1).toUpperCase()}</span>
                            ) : (
                              <IconUser class={styles.avatarFallbackIcon} />
                            )
                          }
                        >
                          {(src) => (
                            <img
                              src={src()}
                              alt={p.name}
                              class={styles.avatarImg}
                              onError={() => markAvatarFailed(p.profile_index, src())}
                            />
                          )}
                        </Show>
                      </div>

                      <Show when={manageMode()}>
                        <span class={`${styles.badgeCorner} ${styles.badgeEdit}`} aria-label="Edit">
                          <IconEdit class={styles.badgeEditIcon} />
                        </span>
                      </Show>
                      <Show when={!manageMode() && p.pin_enabled}>
                        <span class={`${styles.badgeCorner} ${styles.badgeLock}`} aria-label="PIN locked">
                          <IconLock class={styles.badgeLockIcon} />
                        </span>
                      </Show>
                    </div>
                    <span class={styles.profileName}>
                      {p.name || `Profile ${p.profile_index}`}
                    </span>
                  </button>
                );
              }}
            </For>

            <Show when={showAddCard()}>
              <button
                type="button"
                class={styles.card}
                data-focus-id="profile-add"
                style={{ "--card-delay": `${props.profiles.length * 80 + 150}ms` }}
                onClick={() => props.onEditProfile(undefined)}
              >
                <div class={styles.avatarWrap}>
                  <div class={`${styles.avatarCircle} ${styles.addCircle}`}>
                    <IconAdd class={styles.addIcon} />
                  </div>
                </div>
                <span class={styles.addProfileName}>{t("profile_edit_add_title")}</span>
              </button>
            </Show>
          </div>
        </div>

        <button
          type="button"
          class={`${styles.manageBtn} ${manageMode() ? styles.manageBtnActive : ""}`}
          data-focus-id="profiles-manage-toggle"
          onClick={() => setManageMode((v) => !v)}
        >
          {manageMode() ? "Done" : t("profile_manage_profiles")}
        </button>
      </div>

      <PinEntryModal
        open={pinTarget() !== null}
        sessionKey={
          pinTarget() ? `${pinTarget()?.profile_index ?? ""}:${pinIntent()}` : null
        }
        title={t("profile_enter_pin")}
        profileName={pinTarget()?.name ?? ""}
        initialLockoutSeconds={getPinLockoutSeconds(pinTarget()?.pin_locked_until)}
        allowPasswordReset={canResetWithPassword()}
        onVerify={(pin) => {
          const target = pinTarget();
          if (!target) {
            return Promise.reject(new Error("No profile selected."));
          }
          verifySnapshot = { profile: target, intent: pinIntent() };
          return ipc.profileVerifyPin(target.profile_index, pin);
        }}
        onResetWithPassword={async (password) => {
          const target = pinTarget();
          if (!target) {
            throw new Error("No profile selected.");
          }
          verifySnapshot = { profile: target, intent: pinIntent() };
          const res = await ipc.profileClearPinWithPassword(target.profile_index, password);
          if (res.unlocked) {
            const refreshed = await ipc.profileList();
            props.onProfilesUpdated(refreshed);
          }
          return res;
        }}
        onVerified={(_, res) => {
          const target = pinTarget();
          const intent = pinIntent();
          const snap = verifySnapshot;
          verifySnapshot = null;
          if (
            !target ||
            !snap ||
            snap.profile.profile_index !== target.profile_index ||
            snap.intent !== intent
          ) {
            return;
          }
          setPinTarget(null);
          setPinIntent("select");
          if (res.verified_offline) showToast("Unlocked offline");
          if (snap.intent === "edit") {
            props.onEditProfile(snap.profile.profile_index);
          } else {
            props.onSelectProfile(snap.profile);
          }
        }}
        onClose={() => {
          verifySnapshot = null;
          setPinTarget(null);
        }}
      />
    </div>
  );
}
