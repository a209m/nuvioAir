import { createMemo, createSignal, onCleanup, Show } from "solid-js";
import { BrandWordmark } from "../components/BrandWordmark";
import { LoadingArc, primitiveStyles } from "../components/Primitives";
import { IconBack } from "../core/icons";
import { ipc, isTauriRuntime, normalizeError } from "../core/ipc";
import { safeExternalUrl } from "../core/librarySourcesIpc";
import { clampPollIntervalSeconds, formatDeviceLinkCode } from "../core/phase2Helpers";
import type { AuthStateDto, DeviceLinkSessionDto } from "../core/types";
import styles from "./DeviceLinkScreen.module.css";

interface DeviceLinkScreenProps {
  onBack: () => void;
  onApproved: (auth: AuthStateDto) => void;
}

const MAX_POLL_ATTEMPTS = 120;

type LinkPhase = "idle" | "starting" | "waiting" | "completing" | "expired" | "failed";

export function DeviceLinkScreen(props: DeviceLinkScreenProps) {
  const [phase, setPhase] = createSignal<LinkPhase>("idle");
  const [session, setSession] = createSignal<DeviceLinkSessionDto | null>(null);
  const [errorMsg, setErrorMsg] = createSignal<string | null>(null);
  const [openFailed, setOpenFailed] = createSignal(false);

  let disposed = false;
  let sessionSeq = 0;
  let approved = false;
  let activeCode: string | null = null;
  let pollTimer: number | undefined;
  let attemptCount = 0;

  const formattedCode = createMemo(() => {
    const s = session();
    if (!s) return "";
    return s.formatted_code || formatDeviceLinkCode(s.user_code);
  });

  const stopPolling = () => {
    if (pollTimer !== undefined) {
      window.clearTimeout(pollTimer);
      pollTimer = undefined;
    }
  };

  const cancelActiveSession = (code: string | null) => {
    if (!code || approved || !isTauriRuntime()) return;
    void ipc.authDeviceLinkCancel(code).catch(() => {
      // Non-fatal cleanup failure during session transition or teardown.
    });
  };

  const schedulePoll = (code: string, intervalSec: number, seq: number) => {
    stopPolling();
    const delayMs = clampPollIntervalSeconds(intervalSec) * 1000;
    pollTimer = window.setTimeout(() => {
      void runPoll(code, intervalSec, seq);
    }, delayMs);
  };

  const runPoll = async (code: string, intervalSec: number, seq: number) => {
    if (disposed || seq !== sessionSeq || activeCode !== code || phase() !== "waiting") return;
    attemptCount += 1;
    if (attemptCount > MAX_POLL_ATTEMPTS) {
      stopPolling();
      cancelActiveSession(code);
      activeCode = null;
      setPhase("expired");
      return;
    }
    try {
      const res = await ipc.authDeviceLinkPoll(code);
      if (disposed || seq !== sessionSeq || activeCode !== code) return;
      if (res.status === "approved") {
        approved = true;
        stopPolling();
        activeCode = null;
        setPhase("completing");
        try {
          const nextAuth: AuthStateDto = res.auth ?? (await ipc.authGetState());
          if (!disposed && seq === sessionSeq) props.onApproved(nextAuth);
        } catch (err) {
          if (disposed || seq !== sessionSeq) return;
          approved = false;
          setErrorMsg(normalizeError(err));
          setPhase("failed");
        }
        return;
      }
      if (res.status === "expired") {
        stopPolling();
        activeCode = null;
        setPhase("expired");
        return;
      }
      if (res.status === "failed") {
        stopPolling();
        activeCode = null;
        setPhase("failed");
        return;
      }
      schedulePoll(code, intervalSec, seq);
    } catch (err) {
      if (disposed || seq !== sessionSeq) return;
      stopPolling();
      activeCode = null;
      setErrorMsg(normalizeError(err));
      setPhase("failed");
    }
  };

  const startSession = async () => {
    const seq = ++sessionSeq;
    stopPolling();
    const previous = activeCode;
    activeCode = null;
    approved = false;
    attemptCount = 0;
    setOpenFailed(false);
    setErrorMsg(null);
    setSession(null);
    setPhase("starting");
    cancelActiveSession(previous);

    if (!isTauriRuntime()) {
      setPhase("failed");
      return;
    }

    try {
      const created = await ipc.authDeviceLinkStart();
      if (disposed || seq !== sessionSeq) {
        cancelActiveSession(created.device_code);
        return;
      }
      activeCode = created.device_code;
      setSession(created);
      setPhase("waiting");
      schedulePoll(created.device_code, created.poll_interval_seconds, seq);
    } catch (err) {
      if (disposed || seq !== sessionSeq) return;
      setErrorMsg(normalizeError(err));
      setPhase("failed");
    }
  };

  const openVerificationUrl = async () => {
    const uri = safeExternalUrl(session()?.verification_uri_complete);
    if (!uri) {
      if (!disposed) setOpenFailed(true);
      return;
    }
    try {
      await ipc.openExternalUrl(uri);
      if (!disposed) setOpenFailed(false);
    } catch {
      if (!disposed) setOpenFailed(true);
    }
  };

  onCleanup(() => {
    disposed = true;
    sessionSeq += 1;
    stopPolling();
    cancelActiveSession(activeCode);
  });

  return (
    <div class={styles.page} data-focus-group="device-link">
      <button
        type="button"
        class={`${primitiveStyles.iconActionBtn} ${styles.backBtn}`}
        data-focus-id="device-link-back"
        aria-label="Back"
        onClick={props.onBack}
      >
        <IconBack size={22} />
      </button>

      <div class={styles.center}>
        <div class={styles.column}>
          <BrandWordmark class={styles.brandWordmark} />

          <h1 class={styles.heading}>Sign in with Device Code</h1>

          <Show when={phase() === "idle"}>
            <button
              type="button"
              class={styles.secondaryBtn}
              data-focus-id="device-link-start"
              onClick={() => void startSession()}
            >
              Sign in with Device Code
            </button>
          </Show>

          <Show when={phase() === "starting"}>
            <button type="button" class={styles.secondaryBtn} disabled>
              Creating code…
            </button>
          </Show>

          <Show when={phase() === "waiting" || phase() === "completing"}>
            <div class={styles.waitingStack}>
              <div class={styles.codeBox}>
                <span class={styles.codeText}>{formattedCode()}</span>
              </div>

              <button
                type="button"
                class={styles.primaryBtn}
                data-focus-id="device-link-open"
                disabled={phase() === "completing"}
                onClick={() => void openVerificationUrl()}
              >
                <Show
                  when={phase() === "completing"}
                  fallback={<span>Open verification link</span>}
                >
                  <LoadingArc size={20} />
                </Show>
              </button>

              <p class={styles.statusText}>
                {phase() === "completing" ? "Signing you in…" : "Waiting for approval…"}
              </p>

              <Show when={openFailed()}>
                <p class={styles.errorText}>Could not open link in browser.</p>
              </Show>

              <Show when={phase() !== "completing"}>
                <button
                  type="button"
                  class={styles.cancelLink}
                  data-focus-id="device-link-cancel"
                  onClick={() => {
                    sessionSeq += 1;
                    stopPolling();
                    cancelActiveSession(activeCode);
                    activeCode = null;
                    setSession(null);
                    setPhase("idle");
                    props.onBack();
                  }}
                >
                  Cancel
                </button>
              </Show>
            </div>
          </Show>

          <Show when={phase() === "expired" || phase() === "failed"}>
            <div class={styles.waitingStack}>
              <p class={styles.errorText}>
                {phase() === "expired"
                  ? "This code expired."
                  : errorMsg() ?? "Link sign-in failed."}
              </p>
              <button
                type="button"
                class={styles.secondaryBtn}
                data-focus-id="device-link-retry"
                onClick={() => void startSession()}
              >
                Try again
              </button>
            </div>
          </Show>
        </div>
      </div>
    </div>
  );
}
