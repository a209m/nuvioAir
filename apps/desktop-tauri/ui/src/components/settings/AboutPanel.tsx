import { createEffect, createSignal, For, type JSX, onCleanup, Show } from "solid-js";
import {
  IconBrandMdbList,
  IconBrandSimkl,
  IconBrandTrakt,
  IconCloud,
  IconExternalLink,
  IconInfoFilled,
  IconRefresh,
  IconShield,
} from "../../core/icons";
import { ipc, isTauriRuntime, normalizeError } from "../../core/ipc";
import { safeHttpsUrl } from "../../core/updateDialogHelpers";
import {
  aboutGetLicenses,
  aboutGetSupporters,
  updaterCheck,
  updaterInstall,
  type LicenseNoticeDto,
  type SupporterEntryDto,
  type UpdateCheckDto,
} from "../../core/phase78Ipc";
import { BrandWordmark } from "../BrandWordmark";
import { LoadingArc, NuvioDialog, primitiveStyles, showToast } from "../Primitives";
import styles from "./SettingsPanels.module.css";

export interface AboutPanelProps {
  mode: "about" | "supporters_contributors" | "licenses_attributions";
  isFlatpak: boolean;
  appVersion?: string;
  onOpenSupporters?: () => void;
  onOpenLicenses?: () => void;
}

const PRIVACY_URL = "https://nuvio.tv/privacy-policy";

const IconHeart = () => (
  <svg width="20" height="20" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
    <path d="M12 21.35l-1.45-1.32C5.4 15.36 2 12.28 2 8.5 2 5.42 4.42 3 7.5 3c1.74 0 3.41.81 4.5 2.09C13.09 3.81 14.76 3 16.5 3 19.58 3 22 5.42 22 8.5c0 3.78-3.4 6.86-8.55 11.54L12 21.35z" />
  </svg>
);

const IconPolicy = () => (
  <svg width="20" height="20" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
    <path d="M21 5l-9-4-9 4v6c0 5.55 3.84 10.74 9 12 2.3-.56 4.33-1.9 5.88-3.71l-3.12-3.12c-1.94 1.29-4.58 1.07-6.29-.64-1.95-1.95-1.95-5.12 0-7.07s5.12-1.95 7.07 0c1.71 1.71 1.92 4.35.64 6.29l2.9 2.9C20.29 15.69 21 13.38 21 11V5zm-9 7c-1.1 0-2-.9-2-2s.9-2 2-2 2 .9 2 2-.9 2-2 2z" />
  </svg>
);

function initialsOf(name: string): string {
  const parts = name.trim().split(/\s+/).filter(Boolean);
  if (parts.length === 0) return "?";
  if (parts.length === 1) return parts[0]!.slice(0, 2).toUpperCase();
  return `${parts[0]![0] ?? ""}${parts[parts.length - 1]![0] ?? ""}`.toUpperCase();
}

function LicenseBrandIcon(props: { name: string }): JSX.Element {
  const lower = () => props.name.toLowerCase();
  if (lower().includes("trakt")) {
    return <IconBrandTrakt size={24} />;
  }
  if (lower().includes("simkl")) {
    return <IconBrandSimkl size={24} />;
  }
  if (lower().includes("mdblist")) {
    return <IconBrandMdbList size={24} />;
  }
  if (lower().includes("introdb")) {
    return (
      <img
        src="/brand/introdb_favicon.png"
        alt=""
        class={styles.brandIconImg}
      />
    );
  }
  return (
    <span class="nuvio-label-xs" style={{ color: "var(--accent)", "font-weight": 700 }}>
      {initialsOf(props.name)}
    </span>
  );
}

export function AboutPanel(props: AboutPanelProps) {
  const [updateInfo, setUpdateInfo] = createSignal<UpdateCheckDto | null>(null);
  const [updaterOpen, setUpdaterOpen] = createSignal(false);
  const [checkingUpdate, setCheckingUpdate] = createSignal(false);
  const [installingUpdate, setInstallingUpdate] = createSignal(false);
  const [installStatus, setInstallStatus] = createSignal<string | null>(null);
  const [licenses, setLicenses] = createSignal<LicenseNoticeDto[]>([]);
  const [supporters, setSupporters] = createSignal<SupporterEntryDto[]>([]);
  const [loading, setLoading] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);

  let disposed = false;
  let loadModeSeq = 0;

  const loadModeData = async (mode: AboutPanelProps["mode"]) => {
    const seq = ++loadModeSeq;
    setError(null);
    if (mode === "licenses_attributions") {
      setLoading(true);
      try {
        const items = await aboutGetLicenses();
        if (!disposed && seq === loadModeSeq) setLicenses(Array.isArray(items) ? items : []);
      } catch (err) {
        if (!disposed && seq === loadModeSeq) setError(normalizeError(err));
      } finally {
        if (!disposed && seq === loadModeSeq) setLoading(false);
      }
    } else if (mode === "supporters_contributors") {
      setLoading(true);
      try {
        const items = await aboutGetSupporters();
        if (!disposed && seq === loadModeSeq) setSupporters(Array.isArray(items) ? items : []);
      } catch (err) {
        if (!disposed && seq === loadModeSeq) setError(normalizeError(err));
      } finally {
        if (!disposed && seq === loadModeSeq) setLoading(false);
      }
    } else {
      setLoading(false);
    }
  };

  createEffect(() => {
    void loadModeData(props.mode);
  });

  onCleanup(() => {
    disposed = true;
  });

  const handleCheckUpdates = async () => {
    if (props.isFlatpak) return;
    setCheckingUpdate(true);
    setInstallStatus(null);
    setError(null);
    try {
      const res = await updaterCheck();
      if (!disposed) {
        setUpdateInfo(res);
        showToast(res.available ? `Update available: ${res.latest_version ?? ""}` : "Up to date");
      }
    } catch (err) {
      if (!disposed) setError(normalizeError(err));
    } finally {
      if (!disposed) setCheckingUpdate(false);
    }
  };

  const handleInstallUpdate = async () => {
    const info = updateInfo();
    if (props.isFlatpak || !info?.available || !info.verified_signature || installingUpdate()) {
      return;
    }
    setInstallingUpdate(true);
    setInstallStatus(null);
    setError(null);
    let keepLocked = false;
    try {
      const res = await updaterInstall(info.latest_version ?? undefined);
      if (!disposed) {
        keepLocked = res.should_exit;
        setInstallStatus(res.message);
        showToast(res.message);
      }
    } catch (err) {
      if (!disposed) setError(normalizeError(err));
    } finally {
      if (!disposed && !keepLocked) setInstallingUpdate(false);
    }
  };

  const openSafeUrl = (url: string) => {
    const safe = safeHttpsUrl(url);
    if (!safe) return;
    if (isTauriRuntime()) {
      void ipc.openExternalUrl(safe).catch((err) => {
        if (!disposed) setError(normalizeError(err));
      });
    } else if (typeof window !== "undefined") {
      window.open(safe, "_blank", "noopener,noreferrer");
    }
  };

  return (
    <div class={styles.panelStack}>
      <Show when={error()}>
        {(msg) => (
          <div class={styles.errorBox} role="alert">
            {msg()}
          </div>
        )}
      </Show>

      <Show when={props.mode === "about"}>
        <div class={styles.sectionBlock}>
          <span class={styles.sectionLabel}>ABOUT</span>
          <section class={styles.cardGrouped}>
            <button
              type="button"
              class={styles.aboutNavRow}
              onClick={() => props.onOpenSupporters?.()}
            >
              <span class={styles.aboutIconChip}>
                <IconHeart />
              </span>
              <span class={styles.rowInfo}>
                <span class={styles.rowLabel}>Supporters &amp; Contributors</span>
                <span class={styles.rowDesc}>Open recognition and project credits</span>
              </span>
            </button>
            <div class={styles.aboutDivider} aria-hidden="true" />
            <button
              type="button"
              class={styles.aboutNavRow}
              onClick={() => openSafeUrl(PRIVACY_URL)}
            >
              <span class={styles.aboutIconChip}>
                <IconPolicy />
              </span>
              <span class={styles.rowInfo}>
                <span class={styles.rowLabel}>Privacy Policy</span>
                <span class={styles.rowDesc}>Learn how nuvioAir handles your data</span>
              </span>
            </button>
            <div class={styles.aboutDivider} aria-hidden="true" />
            <button
              type="button"
              class={styles.aboutNavRow}
              onClick={() => props.onOpenLicenses?.()}
            >
              <span class={styles.aboutIconChip}>
                <IconInfoFilled size={20} />
              </span>
              <span class={styles.rowInfo}>
                <span class={styles.rowLabel}>Licenses &amp; Attribution</span>
                <span class={styles.rowDesc}>
                  Data sources, acknowledgements, and platform licenses
                </span>
              </span>
            </button>
            <div class={styles.aboutDivider} aria-hidden="true" />
            <button
              type="button"
              class={styles.aboutNavRow}
              onClick={() => setUpdaterOpen(true)}
            >
              <span class={styles.aboutIconChip}>
                <IconCloud size={20} />
              </span>
              <span class={styles.rowInfo}>
                <span class={styles.rowLabel}>Check for updates</span>
                <span class={styles.rowDesc}>Download latest release</span>
              </span>
            </button>
          </section>
        </div>

        <footer class={styles.aboutFooter}>
          <BrandWordmark themeReactive={false} class={styles.aboutFooterWordmark} />
          <p class={styles.aboutFooterMeta}>
            <bdi dir="ltr">nuvioAir · Made with ♥</bdi>
          </p>
          <p class={styles.aboutFooterMeta}>
            <bdi dir="ltr">Version {updateInfo()?.current_version ?? props.appVersion ?? "0.1.9"}</bdi>
          </p>
          <p class={styles.aboutFooterMeta}>
            <bdi dir="ltr">Based on Nuvio 1.1.0-beta.10</bdi>
          </p>
        </footer>

        <NuvioDialog
          open={updaterOpen()}
          title="Check for updates"
          onClose={() => setUpdaterOpen(false)}
          actions={
            <>
              <button
                type="button"
                class={primitiveStyles.btnSecondary}
                onClick={() => setUpdaterOpen(false)}
              >
                Close
              </button>
              <Show when={!props.isFlatpak}>
                <button
                  type="button"
                  class={primitiveStyles.btnPrimary}
                  disabled={checkingUpdate() || installingUpdate()}
                  onClick={() => void handleCheckUpdates()}
                >
                  <IconRefresh size={14} />
                  {checkingUpdate() ? "Checking…" : "Check for Updates"}
                </button>
              </Show>
            </>
          }
        >
          <div class={styles.panelStack} style={{ gap: "12px" }}>
            <div class={styles.cardHeaderIdentity}>
              <span class={styles.rowIconBadge}>
                <IconShield size={18} />
              </span>
              <div style={{ "min-width": 0 }}>
                <h3 class={styles.cardTitle}>Ed25519 Verified Updater</h3>
                <p class={styles.cardSubtitle}>
                  Checks signed release manifests before offering any download.
                </p>
              </div>
            </div>

            <Show when={props.isFlatpak}>
              <div class={styles.noticeBox}>
                In-app updates are managed by Flatpak. Update nuvioAir through your software center or{" "}
                <span class="type-mono">flatpak update</span>.
              </div>
            </Show>

            <Show when={updateInfo()}>
              {(info) => (
                <div class={styles.panelStack} style={{ gap: "10px" }}>
                  <div class={styles.btnRow}>
                    <span
                      class={`${styles.badge} ${info().available ? styles.badgeAccent : styles.badgeSuccess}`}
                    >
                      {info().available
                        ? `Update ${info().latest_version ?? ""} available`
                        : "You are on the latest version"}
                    </span>
                    <span
                      class={`${styles.badge} ${info().verified_signature ? styles.badgeSuccess : styles.badgeWarn}`}
                    >
                      <IconShield size={12} />
                      {info().verified_signature ? "Ed25519 signature verified" : "Signature unverified"}
                    </span>
                  </div>
                  <Show when={info().release_notes}>
                    {(notes) => <pre class={styles.releaseNotes}>{notes()}</pre>}
                  </Show>
                  <Show when={installStatus()}>
                    {(msg) => <div class={styles.noticeBox}>{msg()}</div>}
                  </Show>
                  <Show when={info().available && info().verified_signature}>
                    <div class={styles.btnRow}>
                      <button
                        type="button"
                        class={primitiveStyles.btnPrimary}
                        disabled={installingUpdate() || checkingUpdate()}
                        onClick={() => void handleInstallUpdate()}
                      >
                        {installingUpdate() ? "Downloading & verifying…" : "Install & Restart"}
                      </button>
                      <Show when={safeHttpsUrl(info().download_url)}>
                        {(safeUrl) => (
                          <button
                            type="button"
                            class={primitiveStyles.btnSecondary}
                            disabled={installingUpdate()}
                            onClick={() => openSafeUrl(safeUrl())}
                          >
                            <IconExternalLink size={14} />
                            Download Manually
                          </button>
                        )}
                      </Show>
                    </div>
                  </Show>
                  <Show
                    when={
                      info().available &&
                      !info().verified_signature &&
                      safeHttpsUrl(info().download_url)
                    }
                  >
                    {(safeUrl) => (
                      <div>
                        <button
                          type="button"
                          class={primitiveStyles.btnSecondary}
                          onClick={() => openSafeUrl(safeUrl())}
                        >
                          <IconExternalLink size={14} />
                          Download Update
                        </button>
                      </div>
                    )}
                  </Show>
                </div>
              )}
            </Show>
          </div>
        </NuvioDialog>
      </Show>

      <Show when={props.mode === "supporters_contributors"}>
        <div class={styles.sectionBlock}>
          <span class={styles.sectionLabel}>Community</span>
          <section class={`${styles.card} nuvio-card-depth`}>
            <div>
              <h3 class={styles.cardTitle}>Supporters &amp; Contributors</h3>
              <p class={styles.cardSubtitle} style={{ "margin-top": "4px" }}>
                Thank you to everyone backing nuvioAir development and contributing patches, translations, and testing.
              </p>
            </div>
            <Show
              when={!loading()}
              fallback={
                <div style={{ display: "flex", "justify-content": "center", padding: "32px" }}>
                  <LoadingArc size={24} />
                </div>
              }
            >
              <Show
                when={supporters().length > 0}
                fallback={<div class={styles.noticeBox}>No supporters list published yet.</div>}
              >
                <div class={styles.supportersGrid}>
                  <For each={supporters()}>
                    {(entry) => (
                      <div class={styles.supporterCard}>
                        <span class={styles.supporterAvatar} aria-hidden="true">
                          {initialsOf(entry.name)}
                        </span>
                        <div class={styles.listMeta}>
                          <span class={styles.listTitle}>{entry.name}</span>
                          <span class={styles.listSub}>{entry.role}</span>
                          <div style={{ "margin-top": "4px" }}>
                            <span class={`${styles.badge} ${styles.badgeAccent}`}>{entry.tier}</span>
                          </div>
                        </div>
                      </div>
                    )}
                  </For>
                </div>
              </Show>
            </Show>
          </section>
        </div>
      </Show>

      <Show when={props.mode === "licenses_attributions"}>
        <div class={styles.sectionBlock}>
          <span class={styles.sectionLabel}>Third-Party Notices</span>
          <section class={`${styles.card} nuvio-card-depth`}>
            <div class={styles.cardHeader}>
              <div>
                <h3 class={styles.cardTitle}>Open-Source Licenses &amp; Attributions</h3>
                <p class={styles.cardSubtitle} style={{ "margin-top": "4px" }}>
                  Third-party components bundled or linked by nuvioAir (including GPL-3.0 libmpv &amp; nuvio_engine, MIT silero-vad, and Apache-2.0 sherpa-onnx).
                </p>
              </div>
              <span class={styles.badge}>{licenses().length} notices</span>
            </div>

            <Show
              when={!loading()}
              fallback={
                <div style={{ display: "flex", "justify-content": "center", padding: "32px" }}>
                  <LoadingArc size={24} />
                </div>
              }
            >
              <Show
                when={licenses().length > 0}
                fallback={<div class={styles.noticeBox}>No license notices loaded.</div>}
              >
                <div class={styles.licenseScroll}>
                  <For each={licenses()}>
                    {(lic) => (
                      <details class={styles.licenseDetails}>
                        <summary class={styles.licenseSummary}>
                          <div class={styles.cardHeaderIdentity} style={{ flex: "1", "min-width": 0 }}>
                            <span class={styles.brandIconBadge}>
                              <LicenseBrandIcon name={lic.name} />
                            </span>
                            <div class={styles.listMeta}>
                              <span class={styles.listTitle}>{lic.name}</span>
                              <span class={styles.listSub}>{lic.copyright}</span>
                            </div>
                          </div>
                          <span class={styles.badge}>{lic.license}</span>
                        </summary>
                        <div class={styles.licenseBody}>
                          <span>{lic.copyright}</span>
                          <Show when={safeHttpsUrl(lic.url)}>
                            {(safeUrl) => (
                              <div>
                                <button
                                  type="button"
                                  class={primitiveStyles.btnSecondary}
                                  onClick={() => openSafeUrl(safeUrl())}
                                >
                                  <IconExternalLink size={12} />
                                  {safeUrl()}
                                </button>
                              </div>
                            )}
                          </Show>
                        </div>
                      </details>
                    )}
                  </For>
                </div>
              </Show>
            </Show>
          </section>
        </div>
      </Show>
    </div>
  );
}
