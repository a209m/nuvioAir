import { createMemo, createSignal, Show } from "solid-js";
import {
  DialogSurface,
  LoadingArc,
  NuvioScreenHeader,
  primitiveStyles,
  showToast,
} from "../components/Primitives";
import { ipc, isTauriRuntime, normalizeError } from "../core/ipc";
import { serverHostLabel, validateServerUrl } from "../core/phase2Helpers";
import type { DiscoveredServerDto, ServerStatusDto } from "../core/types";
import styles from "./ServerConfigScreen.module.css";

interface ServerConfigScreenProps {
  server: ServerStatusDto;
  onServerChanged: (next: ServerStatusDto) => void;
  onBack: () => void;
}

export function ServerConfigScreen(props: ServerConfigScreenProps) {
  const [url, setUrl] = createSignal("");
  const [discovering, setDiscovering] = createSignal(false);
  const [switching, setSwitching] = createSignal(false);
  const [discovered, setDiscovered] = createSignal<DiscoveredServerDto | null>(null);
  const [error, setError] = createSignal<string | null>(null);
  const [switchError, setSwitchError] = createSignal<string | null>(null);
  const [confirmOfficialOpen, setConfirmOfficialOpen] = createSignal(false);

  const isInsecureHttp = createMemo(() => {
    const d = discovered();
    return Boolean(d && /^http:\/\//i.test(d.backend_url));
  });

  const handleDiscover = async (e: Event) => {
    e.preventDefault();
    const validationErr = validateServerUrl(url());
    if (validationErr) {
      setError(validationErr);
      return;
    }
    if (!isTauriRuntime()) {
      setError("Server discovery requires the desktop runtime.");
      return;
    }
    setError(null);
    setSwitchError(null);
    setDiscovered(null);
    setDiscovering(true);
    try {
      const result = await ipc.serverDiscover(url().trim());
      setDiscovered(result);
    } catch (err) {
      setError(normalizeError(err));
    } finally {
      setDiscovering(false);
    }
  };

  const handleConnectCustom = async () => {
    const cfg = discovered();
    if (!cfg || switching()) return;
    setSwitchError(null);
    setSwitching(true);
    try {
      const next = await ipc.serverUseCustom(cfg);
      props.onServerChanged(next);
      setDiscovered(null);
      setUrl("");
      showToast(`Connected to ${serverHostLabel(next.backend_url, next.label)}`);
    } catch (err) {
      setSwitchError(normalizeError(err));
    } finally {
      setSwitching(false);
    }
  };

  const handleUseOfficial = async () => {
    if (switching()) return;
    setSwitchError(null);
    setSwitching(true);
    try {
      const next = await ipc.serverUseOfficial();
      props.onServerChanged(next);
      setConfirmOfficialOpen(false);
      setDiscovered(null);
      showToast("Switched back to Official Nuvio server");
    } catch (err) {
      setSwitchError(normalizeError(err));
    } finally {
      setSwitching(false);
    }
  };

  return (
    <div class={styles.page} data-focus-group="server-config">
      <div class={styles.inner}>
        <NuvioScreenHeader
          title="Connect to custom server"
          onBack={props.onBack}
        />

        <div class={styles.sheet}>
          <h2 class="type-title-large">Connect to custom server</h2>
          <p class={styles.subtitle}>
            Enter the URL provided by your server administrator.
          </p>

          <Show when={props.server.is_custom}>
            <div class={styles.detailBox}>
              <span class={styles.detailLabel}>Verified backend</span>
              <span class={styles.detailValue}>
                {props.server.backend_url || props.server.label || "Custom"}
              </span>
            </div>
          </Show>

          <form class={styles.form} onSubmit={(e) => void handleDiscover(e)}>
            <input
              type="url"
              class={styles.urlInput}
              data-focus-id="server-url-input"
              aria-label="Self-hosted server URL"
              placeholder="https://backend.example.com"
              value={url()}
              disabled={discovering() || switching()}
              onInput={(e) => {
                setUrl(e.currentTarget.value);
                setError(null);
              }}
            />

            <Show when={error()}>
              {(msg) => (
                <p class={styles.errorText} role="alert">
                  {msg()}
                </p>
              )}
            </Show>

            <button
              type="submit"
              class={styles.connectBtn}
              data-focus-id="server-discover-btn"
              disabled={!url().trim() || discovering() || switching()}
            >
              <Show when={discovering()} fallback={<span>Connect</span>}>
                <LoadingArc size={16} />
                <span>Checking…</span>
              </Show>
            </button>
          </form>

          <Show when={props.server.is_custom}>
            <button
              type="button"
              class={`${primitiveStyles.btnSecondary} ${styles.officialBtn}`}
              data-focus-id="server-switch-official"
              disabled={switching() || !props.server.has_official_config}
              onClick={() => {
                setSwitchError(null);
                setConfirmOfficialOpen(true);
              }}
            >
              Use official server
            </button>
          </Show>
        </div>
      </div>

      {/* ServerTrustDialog (ServerConnectionDialogs.kt:254-334) */}
      <DialogSurface
        open={Boolean(discovered())}
        title="Review custom server"
        onClose={() => {
          if (!switching()) {
            setDiscovered(null);
            setSwitchError(null);
          }
        }}
        actions={
          <>
            <button
              type="button"
              class={primitiveStyles.btnSecondary}
              disabled={switching()}
              onClick={() => {
                setDiscovered(null);
                setSwitchError(null);
              }}
            >
              Cancel
            </button>
            <button
              type="button"
              class={primitiveStyles.btnPrimary}
              disabled={switching()}
              onClick={() => void handleConnectCustom()}
            >
              {switching() ? "Switching…" : "Trust and connect"}
            </button>
          </>
        }
      >
        <div class={styles.dialogStack}>
          <p class={styles.dialogDesc}>
            Review this server configuration before switching.
          </p>
          <div class={styles.detailBox}>
            <span class={styles.detailLabel}>Verified backend</span>
            <span class={styles.detailValue}>{discovered()?.backend_url ?? ""}</span>
          </div>
          <div class={styles.detailBox}>
            <span class={styles.detailLabel}>Publishable key</span>
            <span class={styles.detailValue}>
              {discovered()?.publishable_key_hint || "Discovered from server"}
            </span>
          </div>
          <div class={styles.warningBox}>
            <span class={styles.warningTitle}>Security warning</span>
            <p class={styles.warningBody}>
              {isInsecureHttp()
                ? "This server uses unencrypted HTTP."
                : "Only connect to a server you trust."}
            </p>
            <p class={styles.warningNote}>
              Your credentials and synced data will be sent to this server.
            </p>
          </div>
          <Show when={switchError()}>
            {(msg) => <p class={styles.errorText}>{msg()}</p>}
          </Show>
        </div>
      </DialogSurface>

      {/* OfficialServerDialog (ServerConnectionDialogs.kt:337-368) */}
      <DialogSurface
        open={confirmOfficialOpen()}
        title="Use official server"
        onClose={() => {
          if (!switching()) {
            setConfirmOfficialOpen(false);
            setSwitchError(null);
          }
        }}
        actions={
          <>
            <button
              type="button"
              class={primitiveStyles.btnSecondary}
              disabled={switching()}
              onClick={() => {
                setConfirmOfficialOpen(false);
                setSwitchError(null);
              }}
            >
              Cancel
            </button>
            <button
              type="button"
              class={primitiveStyles.btnPrimary}
              disabled={switching()}
              onClick={() => void handleUseOfficial()}
            >
              {switching() ? "Switching…" : "Use official"}
            </button>
          </>
        }
      >
        <div class={styles.dialogStack}>
          <p class={styles.dialogDesc}>
            Switching back signs you out of the custom server and clears your local session.
          </p>
          <Show when={switchError()}>
            {(msg) => <p class={styles.errorText}>{msg()}</p>}
          </Show>
        </div>
      </DialogSurface>
    </div>
  );
}
