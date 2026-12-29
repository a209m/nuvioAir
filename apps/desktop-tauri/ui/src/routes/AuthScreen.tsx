import {
  createEffect,
  createMemo,
  createSignal,
  onCleanup,
  onMount,
  Show,
} from "solid-js";
import {
  DialogSurface,
  LoadingArc,
  primitiveStyles,
  showToast,
} from "../components/Primitives";
import { BrandWordmark } from "../components/BrandWordmark";
import {
  IconBack,
  IconEye,
  IconLock,
  IconMail,
  IconMoreVert,
  IconVisibilityOff,
} from "../core/icons";
import { ipc, isTauriRuntime, normalizeError } from "../core/ipc";
import { safeExternalUrl } from "../core/librarySourcesIpc";
import {
  clampPollIntervalSeconds,
  formatServerTrustWarning,
  validateServerUrl,
} from "../core/phase2Helpers";
import type {
  AuthStateDto,
  DeviceLinkSessionDto,
  DiscoveredServerDto,
  NetworkConditionDto,
  ServerStatusDto,
} from "../core/types";
import styles from "./AuthScreen.module.css";

interface AuthScreenProps {
  auth: AuthStateDto;
  server: ServerStatusDto;
  networkCondition: NetworkConditionDto;
  signedOutNotice: boolean;
  policy?: Record<string, unknown>;
  onAuthChange: (next: AuthStateDto) => void;
  onServerChanged?: (next: ServerStatusDto) => void;
  onRefreshNetwork: () => Promise<void>;
  onDismissSignedOutNotice: () => Promise<void>;
  onAuthenticated: () => void;
  onBack?: () => void;
}

const MAX_POLL_ATTEMPTS = 120;
const UNCONFIGURED_CLOUD_SERVER_MSG =
  "Cloud server is not configured in this local build. Use the menu (⋮) to connect a custom server, set NUVIO_SUPABASE_URL and NUVIO_SUPABASE_ANON_KEY in runtime.env, or select Continue without an account.";

function readUiScale(): number {
  if (typeof document === "undefined") return 1;
  const raw = parseFloat(getComputedStyle(document.documentElement).getPropertyValue("--ui-scale"));
  return Number.isFinite(raw) && raw > 0 ? raw : 1;
}

type DeviceLinkPhase =
  | { kind: "idle" }
  | { kind: "starting" }
  | { kind: "waiting"; session: DeviceLinkSessionDto; isCompleting: boolean }
  | { kind: "failed"; reason: "expired" | "failed" };

export function AuthScreen(props: AuthScreenProps) {
  const [isSignUp, setIsSignUp] = createSignal(false);
  const [email, setEmail] = createSignal("");
  const [password, setPassword] = createSignal("");
  const [passwordVisible, setPasswordVisible] = createSignal(false);
  const [isLoading, setIsLoading] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [dismissedRemoteError, setDismissedRemoteError] = createSignal<string | null>(null);
  const customServersEnabled = createMemo(
    () => props.policy?.custom_server_connections_enabled !== false,
  );

  // Width-based scaling matching AuthScreen.kt:170,269
  const [largeScale, setLargeScale] = createSignal(1);
  const [compactLarge, setCompactLarge] = createSignal(false);
  const [paneWidthDp, setPaneWidthDp] = createSignal(460);

  // Inline DeviceLinkAuthSection state (polls ONLY after explicit user click)
  const [deviceLink, setDeviceLink] = createSignal<DeviceLinkPhase>({ kind: "idle" });
  const [openLinkFailed, setOpenLinkFailed] = createSignal(false);

  // ServerConnectionMenu / Sheet / Dialogs state
  const [menuOpen, setMenuOpen] = createSignal(false);
  const [showServerSheet, setShowServerSheet] = createSignal(false);
  const [showOfficialDialog, setShowOfficialDialog] = createSignal(false);
  const [serverUrl, setServerUrl] = createSignal("");
  const [discovering, setDiscovering] = createSignal(false);
  const [discoveryError, setDiscoveryError] = createSignal<string | null>(null);
  const [discoveredServer, setDiscoveredServer] = createSignal<DiscoveredServerDto | null>(null);
  const [switchingServer, setSwitchingServer] = createSignal(false);
  const [switchError, setSwitchError] = createSignal<string | null>(null);

  let disposed = false;
  let activeDeviceCode: string | null = null;
  let pollTimer: number | undefined;
  let pollAttempts = 0;
  let menuAnchorRef: HTMLDivElement | undefined;

  const stopPolling = () => {
    if (pollTimer !== undefined) {
      window.clearTimeout(pollTimer);
      pollTimer = undefined;
    }
  };

  let deviceLinkSeq = 0;

  const cancelDeviceLink = () => {
    deviceLinkSeq += 1;
    stopPolling();
    const code = activeDeviceCode;
    activeDeviceCode = null;
    pollAttempts = 0;
    setOpenLinkFailed(false);
    setDeviceLink({ kind: "idle" });
    if (code && isTauriRuntime()) {
      void ipc.authDeviceLinkCancel(code).catch((err) => {
        console.warn("authDeviceLinkCancel failed:", err);
      });
    }
  };

  const schedulePoll = (code: string, intervalSec: number) => {
    stopPolling();
    const delayMs = clampPollIntervalSeconds(intervalSec) * 1000;
    pollTimer = window.setTimeout(() => {
      void runPoll(code, intervalSec);
    }, delayMs);
  };

  const runPoll = async (code: string, intervalSec: number) => {
    if (disposed || activeDeviceCode !== code) return;
    pollAttempts += 1;
    if (pollAttempts > MAX_POLL_ATTEMPTS) {
      activeDeviceCode = null;
      setDeviceLink({ kind: "failed", reason: "expired" });
      return;
    }
    try {
      const res = await ipc.authDeviceLinkPoll(code);
      if (disposed || activeDeviceCode !== code) return;
      if (res.status === "approved") {
        stopPolling();
        activeDeviceCode = null;
        const current = deviceLink();
        if (current.kind === "waiting") {
          setDeviceLink({ ...current, isCompleting: true });
        }
        const nextAuth: AuthStateDto = res.auth ?? (await ipc.authGetState());
        if (!disposed) {
          props.onAuthChange(nextAuth);
          props.onAuthenticated();
        }
        return;
      }
      if (res.status === "expired") {
        stopPolling();
        activeDeviceCode = null;
        setDeviceLink({ kind: "failed", reason: "expired" });
        return;
      }
      if (res.status === "failed") {
        stopPolling();
        activeDeviceCode = null;
        setDeviceLink({ kind: "failed", reason: "failed" });
        return;
      }
      schedulePoll(code, intervalSec);
    } catch {
      if (disposed || activeDeviceCode !== code) return;
      stopPolling();
      activeDeviceCode = null;
      setDeviceLink({ kind: "failed", reason: "failed" });
    }
  };

  const startDeviceLink = async () => {
    if (isLoading()) return;
    const seq = ++deviceLinkSeq;
    stopPolling();
    const prev = activeDeviceCode;
    activeDeviceCode = null;
    if (prev && isTauriRuntime()) {
      void ipc.authDeviceLinkCancel(prev).catch((err) => {
        console.warn("authDeviceLinkCancel (restart) failed:", err);
      });
    }
    setError(null);
    setOpenLinkFailed(false);
    pollAttempts = 0;
    setDeviceLink({ kind: "starting" });

    if (!isTauriRuntime()) {
      setDeviceLink({ kind: "failed", reason: "failed" });
      return;
    }

    if (!props.server.is_custom && !props.server.has_official_config) {
      setDeviceLink({ kind: "idle" });
      setError(UNCONFIGURED_CLOUD_SERVER_MSG);
      return;
    }

    try {
      const session = await ipc.authDeviceLinkStart();
      if (disposed || seq !== deviceLinkSeq) {
        void ipc.authDeviceLinkCancel(session.device_code).catch((err) => {
          console.warn("authDeviceLinkCancel (stale/unmounted) failed:", err);
        });
        return;
      }
      activeDeviceCode = session.device_code;
      setDeviceLink({ kind: "waiting", session, isCompleting: false });
      schedulePoll(session.device_code, session.poll_interval_seconds);
    } catch (err) {
      if (disposed || seq !== deviceLinkSeq) return;
      setError(normalizeError(err));
      setDeviceLink({ kind: "failed", reason: "failed" });
    }
  };

  onMount(() => {
    const syncScale = () => {
      const s = readUiScale();
      const widthDp = window.innerWidth / s;
      const scale = Math.max(1, Math.min(1.32, widthDp / 1194));
      setLargeScale(scale);
      setCompactLarge(widthDp < 1100);
      const rawPane = Math.max(460 * scale, Math.min(720 * scale, widthDp * 0.3));
      setPaneWidthDp(widthDp < 1100 ? 460 : rawPane);
    };
    syncScale();
    window.addEventListener("resize", syncScale);
    onCleanup(() => {
      disposed = true;
      deviceLinkSeq += 1;
      window.removeEventListener("resize", syncScale);
      stopPolling();
      if (activeDeviceCode && isTauriRuntime()) {
        void ipc.authDeviceLinkCancel(activeDeviceCode).catch((err) => {
          console.warn("authDeviceLinkCancel (cleanup) failed:", err);
        });
      }
      activeDeviceCode = null;
    });
  });

  // Cancel device link on server change (AuthScreen.kt:226-231)
  let lastBackendUrl = props.server.backend_url;
  createEffect(() => {
    const nextUrl = props.server.backend_url;
    if (nextUrl !== lastBackendUrl) {
      lastBackendUrl = nextUrl;
      cancelDeviceLink();
      if (!props.server.is_custom) setShowOfficialDialog(false);
    }
  });

  createEffect(() => {
    if (!menuOpen()) return;
    const onDocDown = (e: MouseEvent) => {
      if (menuAnchorRef && !menuAnchorRef.contains(e.target as Node)) {
        setMenuOpen(false);
      }
    };
    const tid = window.setTimeout(() => document.addEventListener("pointerdown", onDocDown), 0);
    onCleanup(() => {
      window.clearTimeout(tid);
      document.removeEventListener("pointerdown", onDocDown);
    });
  });

  const authError = createMemo(() => {
    const local = error();
    if (local) return local;
    if (
      props.auth.status === "unauthenticated" &&
      props.auth.error &&
      props.auth.error !== dismissedRemoteError()
    ) {
      return props.auth.error;
    }
    if (props.signedOutNotice) {
      return "Your session ended. Please sign in again.";
    }
    return null;
  });

  const clearFeedback = () => {
    setError(null);
    if (props.auth.status === "unauthenticated" && props.auth.error) {
      setDismissedRemoteError(props.auth.error);
    }
    if (props.signedOutNotice) {
      void props.onDismissSignedOutNotice();
    }
  };

  const toggleAuthMode = () => {
    cancelDeviceLink();
    setIsSignUp((v) => !v);
    clearFeedback();
  };

  const handleSubmit = async (e: Event) => {
    e.preventDefault();
    const trimmedEmail = email().trim();
    if (!trimmedEmail || password().length < 6 || isLoading()) return;
    cancelDeviceLink();
    if (!isTauriRuntime()) {
      setError("Account sign-in requires the desktop runtime.");
      return;
    }
    if (!props.server.is_custom && !props.server.has_official_config) {
      setError(UNCONFIGURED_CLOUD_SERVER_MSG);
      return;
    }
    setError(null);
    setIsLoading(true);
    try {
      const next = isSignUp()
        ? await ipc.authSignUpEmail(trimmedEmail, password())
        : await ipc.authSignInEmail(trimmedEmail, password());
      props.onAuthChange(next);
      if (next.status === "authenticated") {
        setPassword("");
        props.onAuthenticated();
      } else if (next.status === "unauthenticated" && next.error) {
        setError(next.error);
      } else if (isSignUp()) {
        showToast("Check your email to confirm your account.");
      }
    } catch (err) {
      setError(normalizeError(err));
    } finally {
      setIsLoading(false);
    }
  };

  const handleContinueWithoutAccount = async () => {
    if (isLoading()) return;
    cancelDeviceLink();
    setError(null);
    if (!isTauriRuntime()) {
      props.onAuthChange({
        status: "authenticated",
        user_id: "preview-guest",
        email: null,
        is_anonymous: true,
      });
      props.onAuthenticated();
      return;
    }
    try {
      const next = await ipc.authSignInOfflineGuest();
      props.onAuthChange(next);
      props.onAuthenticated();
    } catch (err) {
      setError(normalizeError(err));
    }
  };

  const handleDiscoverServer = async (e: Event) => {
    e.preventDefault();
    const trimmed = serverUrl().trim();
    const validationErr = validateServerUrl(trimmed);
    if (validationErr) {
      setDiscoveryError(validationErr);
      return;
    }
    if (!isTauriRuntime()) {
      setDiscoveryError("Server discovery requires the desktop runtime.");
      return;
    }
    setDiscoveryError(null);
    setSwitchError(null);
    setDiscovering(true);
    try {
      const found = await ipc.serverDiscover(trimmed);
      setDiscoveredServer(found);
      setShowServerSheet(false);
    } catch (err) {
      setDiscoveryError(normalizeError(err));
    } finally {
      setDiscovering(false);
    }
  };

  const handleConfirmCustomServer = async () => {
    const cfg = discoveredServer();
    if (!cfg || switchingServer()) return;
    setSwitchingServer(true);
    setSwitchError(null);
    try {
      const next = await ipc.serverUseCustom(cfg);
      setDiscoveredServer(null);
      setServerUrl("");
      setError(null);
      setDismissedRemoteError(null);
      props.onServerChanged?.(next);
    } catch (err) {
      setSwitchError(normalizeError(err));
    } finally {
      setSwitchingServer(false);
    }
  };

  const handleConfirmOfficialServer = async () => {
    if (switchingServer()) return;
    setSwitchingServer(true);
    setSwitchError(null);
    try {
      const next = await ipc.serverUseOfficial();
      setShowOfficialDialog(false);
      setError(null);
      setDismissedRemoteError(null);
      props.onServerChanged?.(next);
    } catch (err) {
      setSwitchError(normalizeError(err));
    } finally {
      setSwitchingServer(false);
    }
  };

  const serverWarningMessage = createMemo(() => {
    const s = discoveredServer();
    return formatServerTrustWarning(s?.backend_url ?? "", s?.is_public_host);
  });

  const formHorizontalPaddingDp = createMemo(() =>
    Math.max(48, Math.min(96, paneWidthDp() * 0.14)),
  );

  return (
    <div
      class={styles.page}
      data-focus-group="auth"
      data-compact-large={compactLarge() ? "1" : "0"}
      style={{
        "--auth-s": String(largeScale()),
        "--auth-pane-w": `calc(${paneWidthDp()} * var(--dp))`,
        "--auth-form-pad-x": `calc(${formHorizontalPaddingDp()} * var(--dp))`,
      }}
    >
      <Show when={props.onBack}>
        <button
          type="button"
          class={`${primitiveStyles.iconActionBtn} ${styles.backBtn}`}
          data-focus-id="auth-back"
          aria-label="Back"
          onClick={props.onBack}
        >
          <IconBack size={22} />
        </button>
      </Show>

      {/* ServerConnectionMenu: TopStart per AuthScreen.kt:365, TopEnd when onBack occupies TopStart */}
      <Show when={customServersEnabled()}>
        <div
          ref={(el) => (menuAnchorRef = el)}
          class={`${styles.menuAnchor} ${props.onBack ? styles.menuAnchorEnd : ""}`}
        >
          <button
            type="button"
            class={styles.moreBtn}
            data-focus-id="auth-server-menu"
            aria-label="Server connection options"
            aria-expanded={menuOpen()}
            onClick={() => setMenuOpen((v) => !v)}
          >
            <IconMoreVert class={styles.moreIcon} />
          </button>
          <Show when={menuOpen()}>
            <div class={`${styles.menuPanel} nuvio-surface-edge`} role="menu">
              <button
                type="button"
                role="menuitem"
                class={styles.menuItem}
                disabled={!props.server.is_custom}
                onClick={() => {
                  setMenuOpen(false);
                  setSwitchError(null);
                  setShowOfficialDialog(true);
                }}
              >
                Use official server
              </button>
              <button
                type="button"
                role="menuitem"
                class={styles.menuItem}
                onClick={() => {
                  setMenuOpen(false);
                  setDiscoveryError(null);
                  setSwitchError(null);
                  setDiscoveredServer(null);
                  setShowServerSheet(true);
                }}
              >
                {props.server.is_custom ? "Change custom server" : "Connect to custom server"}
              </button>
            </div>
          </Show>
        </div>
      </Show>

      <div class={styles.layout}>
        {/* Wide brand pane (>=900dp) */}
        <section class={styles.brandPane} aria-label="nuvioAir">
          <BrandWordmark class={styles.brandWordmark} />
          <h1 class={styles.brandTagline}>Watch your library, anywhere</h1>
          <p class={styles.brandSubtitle}>
            Sign up to sync your data across devices
          </p>
        </section>

        {/* Right flat pane (no inner card, no blur, no shadow) */}
        <section class={styles.formPane} aria-label="Authentication">
          <div class={styles.formInner}>
            {/* Mobile lockup (<900dp) */}
            <div class={styles.mobileBrand}>
              <BrandWordmark class={styles.mobileWordmark} />
              <p class={styles.mobileTagline}>Watch your library, anywhere</p>
            </div>

            <div class={styles.heading}>
              <h2 class={styles.headingTitle}>
                {isSignUp() ? "Create Account" : "Welcome Back"}
              </h2>
              <p class={styles.headingSubtitle}>
                {isSignUp()
                  ? "Sign up to sync your data across devices"
                  : "Sign in to access your library and progress"}
              </p>
            </div>

            <form class={styles.form} onSubmit={(e) => void handleSubmit(e)} novalidate>
              <div class={styles.fieldRow}>
                <IconMail class={styles.fieldIcon} />
                <input
                  type="email"
                  class={styles.textInput}
                  data-focus-id="auth-email"
                  autocomplete="email"
                  placeholder="Email"
                  aria-label="Email"
                  value={email()}
                  disabled={isLoading()}
                  onInput={(e) => {
                    setEmail(e.currentTarget.value);
                    clearFeedback();
                  }}
                />
              </div>

              <div class={styles.fieldRow}>
                <IconLock class={styles.fieldIcon} />
                <input
                  type={passwordVisible() ? "text" : "password"}
                  class={styles.textInput}
                  data-focus-id="auth-password"
                  autocomplete={isSignUp() ? "new-password" : "current-password"}
                  placeholder="Password"
                  aria-label="Password"
                  value={password()}
                  disabled={isLoading()}
                  onInput={(e) => {
                    setPassword(e.currentTarget.value);
                    clearFeedback();
                  }}
                />
                <button
                  type="button"
                  class={styles.visibilityBtn}
                  data-focus-id="auth-password-toggle"
                  aria-label={passwordVisible() ? "Hide password" : "Show password"}
                  onClick={() => setPasswordVisible((v) => !v)}
                >
                  {passwordVisible() ? (
                    <IconVisibilityOff class={styles.passwordIcon} />
                  ) : (
                    <IconEye class={styles.passwordIcon} />
                  )}
                </button>
              </div>

              <Show when={authError()}>
                {(msg) => (
                  <p class={styles.errorText} role="alert">
                    {msg()}
                  </p>
                )}
              </Show>

              <Show when={isSignUp()}>
                <p class={styles.termsRow}>
                  By signing up, I agree to the{" "}
                  <button
                    type="button"
                    class={styles.termsLink}
                    data-focus-id="auth-terms"
                    onClick={() => {
                      void ipc.openExternalUrl("https://nuvio.tv/terms").catch(() => {
                        showToast("Open https://nuvio.tv/terms in your browser");
                      });
                    }}
                  >
                    Terms
                  </button>
                </p>
              </Show>

              <button
                type="submit"
                class={styles.primaryBtn}
                data-focus-id="auth-submit"
                disabled={isLoading()}
              >
                <Show
                  when={isLoading()}
                  fallback={<span>{isSignUp() ? "Create Account" : "Sign In"}</span>}
                >
                  <LoadingArc size={20} />
                </Show>
              </button>

              <div class={styles.modeToggle}>
                <span class={styles.modePrompt}>
                  {isSignUp() ? "Already have an account?" : "Don't have an account?"}
                </span>
                <button
                  type="button"
                  class={styles.modeLink}
                  data-focus-id="auth-mode-toggle"
                  onClick={toggleAuthMode}
                >
                  {isSignUp() ? "Sign In" : "Sign Up"}
                </button>
              </div>

              <div class={styles.divider} aria-hidden="true">
                <span class={styles.dividerLine} />
                <span>or</span>
                <span class={styles.dividerLine} />
              </div>

              {/* Inline DeviceLinkAuthSection (no QR, no copy button) */}
              <Show when={!isSignUp() && props.server.capabilities.tv_login}>
                <div class={styles.deviceLinkSlot}>
                  <Show when={deviceLink().kind === "idle"}>
                    <button
                      type="button"
                      class={styles.secondaryBtn}
                      data-focus-id="auth-device-link"
                      disabled={isLoading()}
                      onClick={() => void startDeviceLink()}
                    >
                      Sign in with Device Code
                    </button>
                  </Show>

                  <Show when={deviceLink().kind === "starting"}>
                    <button type="button" class={styles.secondaryBtn} disabled>
                      Creating code…
                    </button>
                  </Show>

                  <Show when={deviceLink().kind === "waiting"}>
                    {(() => {
                      const waiting = () =>
                        deviceLink() as Extract<DeviceLinkPhase, { kind: "waiting" }>;
                      return (
                        <div class={styles.deviceLinkWaiting}>
                          <div class={styles.codeBox}>
                            <span class={styles.codeText}>
                              {waiting().session.formatted_code || waiting().session.user_code}
                            </span>
                          </div>
                          <button
                            type="button"
                            class={styles.primaryBtn}
                            disabled={isLoading() || waiting().isCompleting}
                            onClick={() => {
                              const url = safeExternalUrl(
                                waiting().session.verification_uri_complete,
                              );
                              if (!url) {
                                setOpenLinkFailed(true);
                                return;
                              }
                              void ipc
                                .openExternalUrl(url)
                                .then(() => setOpenLinkFailed(false))
                                .catch(() => setOpenLinkFailed(true));
                            }}
                          >
                            <Show
                              when={waiting().isCompleting}
                              fallback={<span>Open verification link</span>}
                            >
                              <LoadingArc size={20} />
                            </Show>
                          </button>
                          <p class={styles.linkStatusText}>
                            {waiting().isCompleting
                              ? "Signing you in…"
                              : "Waiting for approval…"}
                          </p>
                          <Show when={openLinkFailed()}>
                            <p class={styles.errorTextCenter}>
                              Could not open link in browser.
                            </p>
                          </Show>
                          <Show when={!waiting().isCompleting}>
                            <button
                              type="button"
                              class={styles.linkCancel}
                              onClick={cancelDeviceLink}
                            >
                              Cancel
                            </button>
                          </Show>
                        </div>
                      );
                    })()}
                  </Show>

                  <Show when={deviceLink().kind === "failed"}>
                    <div class={styles.deviceLinkWaiting}>
                      <p class={styles.errorTextCenter}>
                        {(deviceLink() as Extract<DeviceLinkPhase, { kind: "failed" }>).reason ===
                        "expired"
                          ? "This code expired."
                          : "Link sign-in failed."}
                      </p>
                      <button
                        type="button"
                        class={styles.secondaryBtn}
                        disabled={isLoading()}
                        onClick={() => void startDeviceLink()}
                      >
                        Try again
                      </button>
                    </div>
                  </Show>
                </div>
              </Show>

              <button
                type="button"
                class={`${styles.secondaryBtn} ${styles.guestBtn}`}
                data-focus-id="auth-guest"
                disabled={isLoading()}
                onClick={() => void handleContinueWithoutAccount()}
              >
                Continue without an account
              </button>

              <p class={styles.localNote}>Your data will only be stored locally</p>
            </form>
          </div>
        </section>
      </div>

      {/* ServerConnectionSheet (ServerConnectionDialogs.kt:141-251) */}
      <Show when={customServersEnabled() && showServerSheet() && !discoveredServer()}>
        <div
          class={styles.sheetBackdrop}
          data-focus-zone="overlay"
          onClick={(e) => {
            if (e.target === e.currentTarget && !discovering()) {
              setShowServerSheet(false);
              setDiscoveryError(null);
            }
          }}
        >
          <form
            class={`${styles.sheet} nuvio-surface-edge`}
            role="dialog"
            aria-modal="true"
            aria-label="Connect to custom server"
            onSubmit={(e) => void handleDiscoverServer(e)}
          >
            <div class={styles.sheetHandle} aria-hidden="true" />
            <h2 class="type-title-large">Connect to custom server</h2>
            <p class={styles.sheetSubtitle}>
              Enter the URL provided by your server administrator.
            </p>
            <input
              type="url"
              class={styles.sheetInput}
              placeholder="https://backend.example.com"
              value={serverUrl()}
              disabled={discovering()}
              onInput={(e) => {
                setServerUrl(e.currentTarget.value);
                setDiscoveryError(null);
              }}
            />
            <Show when={discoveryError()}>
              {(msg) => <p class={styles.sheetError}>{msg()}</p>}
            </Show>
            <button
              type="submit"
              class={styles.sheetPrimaryBtn}
              disabled={!serverUrl().trim() || discovering()}
            >
              <Show when={discovering()} fallback={<span>Connect</span>}>
                <LoadingArc size={16} />
                <span>Checking…</span>
              </Show>
            </button>
          </form>
        </div>
      </Show>

      {/* ServerTrustDialog (ServerConnectionDialogs.kt:254-334) */}
      <DialogSurface
        open={customServersEnabled() && Boolean(discoveredServer())}
        title="Review custom server"
        onClose={() => {
          if (!switchingServer()) {
            setDiscoveredServer(null);
            setSwitchError(null);
          }
        }}
        actions={
          <>
            <button
              type="button"
              class={primitiveStyles.btnSecondary}
              disabled={switchingServer()}
              onClick={() => {
                setDiscoveredServer(null);
                setSwitchError(null);
              }}
            >
              Cancel
            </button>
            <button
              type="button"
              class={primitiveStyles.btnPrimary}
              disabled={switchingServer()}
              onClick={() => void handleConfirmCustomServer()}
            >
              {switchingServer() ? "Switching…" : "Trust and connect"}
            </button>
          </>
        }
      >
        <div class={styles.dialogStack}>
          <p class={styles.dialogDesc}>
            Review this server configuration before switching.
          </p>
          <div class={styles.serverDetailBox}>
            <span class={styles.serverDetailLabel}>Verified backend</span>
            <span class={styles.serverDetailValue}>
              {discoveredServer()?.backend_url ?? ""}
            </span>
          </div>
          <div class={styles.serverDetailBox}>
            <span class={styles.serverDetailLabel}>Publishable key</span>
            <span class={styles.serverDetailValue}>
              {discoveredServer()?.publishable_key_hint || "Discovered from server"}
            </span>
          </div>
          <div class={styles.serverWarningBox}>
            <span class={styles.serverWarningTitle}>Security warning</span>
            <p class={styles.serverWarningBody}>
              {serverWarningMessage()}
            </p>
            <p class={styles.serverWarningNote}>
              Your credentials and synced data will be sent to this server.
            </p>
          </div>
          <Show when={switchError()}>
            {(msg) => <p class={styles.sheetError}>{msg()}</p>}
          </Show>
        </div>
      </DialogSurface>

      {/* OfficialServerDialog (ServerConnectionDialogs.kt:337-368) */}
      <DialogSurface
        open={customServersEnabled() && showOfficialDialog()}
        title="Use official server"
        onClose={() => {
          if (!switchingServer()) {
            setShowOfficialDialog(false);
            setSwitchError(null);
          }
        }}
        actions={
          <>
            <button
              type="button"
              class={primitiveStyles.btnSecondary}
              disabled={switchingServer()}
              onClick={() => {
                setShowOfficialDialog(false);
                setSwitchError(null);
              }}
            >
              Cancel
            </button>
            <button
              type="button"
              class={primitiveStyles.btnPrimary}
              disabled={switchingServer()}
              onClick={() => void handleConfirmOfficialServer()}
            >
              {switchingServer() ? "Switching…" : "Use official"}
            </button>
          </>
        }
      >
        <div class={styles.dialogStack}>
          <p class={styles.dialogDesc}>
            Switching back signs you out of the custom server and clears your local session.
          </p>
          <Show when={switchError()}>
            {(msg) => <p class={styles.sheetError}>{msg()}</p>}
          </Show>
        </div>
      </DialogSurface>
    </div>
  );
}
