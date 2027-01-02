import { createMemo, createUniqueId, onCleanup, onMount, Show } from "solid-js";
import { Portal } from "solid-js/web";
import { IconAlertTriangle, IconArrowForward, IconBrandMark, IconCheck, IconClose, IconDownloadFilled, IconExternalLink, IconShield } from "../core/icons";
import { router } from "../core/router";
import { deriveUpdateDialogViewModel, type UpdateDialogInfo } from "../core/updateDialogHelpers";
import { acquireOverlay, LoadingArc, primitiveStyles, releaseOverlay } from "./Primitives";
import styles from "./UpdateAvailableDialog.module.css";

export interface UpdateAvailableDialogProps {
  open: boolean;
  info: UpdateDialogInfo | null | undefined;
  installing: boolean;
  restarting: boolean;
  statusMessage?: string | null;
  error: string | null;
  onDismiss: () => void;
  onInstall: () => void;
  onOpenDownloadUrl?: (url: string) => void;
}

function getFocusableElements(root: HTMLElement): HTMLElement[] {
  const selector =
    "button:not([disabled]),a[href],input:not([disabled]),select:not([disabled]),textarea:not([disabled]),[tabindex]:not([tabindex='-1'])";
  return Array.from(root.querySelectorAll<HTMLElement>(selector)).filter(
    (el) => el.offsetParent !== null,
  );
}

function ButtonSpinner() {
  return (
    <svg class={styles.btnSpinner} viewBox="0 0 24 24" fill="none" aria-hidden="true">
      <circle cx="12" cy="12" r="9" stroke="currentColor" stroke-width="2.5" stroke-opacity="0.28" />
      <path d="M21 12a9 9 0 0 0-9-9" stroke="currentColor" stroke-width="2.5" stroke-linecap="round" />
    </svg>
  );
}

function UpdateAvailableDialogContent(
  props: Omit<UpdateAvailableDialogProps, "open" | "info"> & {
    info: UpdateDialogInfo;
  },
) {
  let dialogRef: HTMLDivElement | undefined;
  let installBtnRef: HTMLButtonElement | undefined;
  let backdropPointerDown = false;

  const titleId = createUniqueId();
  const descId = createUniqueId();

  const vm = createMemo(() =>
    deriveUpdateDialogViewModel({
      info: props.info,
      installing: props.installing,
      restarting: props.restarting,
      statusMessage: props.statusMessage,
      error: props.error,
    }),
  );

  const trustTooltip = () =>
    vm().trustVerified
      ? "Release manifest verified with Ed25519; installer verified with SHA-256 before launch."
      : "Release manifest signature could not be verified.";

  const canManualDownload = () =>
    Boolean(props.error && !vm().busy && vm().safeDownloadUrl && props.onOpenDownloadUrl);

  const errorHintText = () =>
    vm().safeDownloadUrl && props.onOpenDownloadUrl
      ? "Try again, or download the release manually."
      : "Check your network connection and try again.";

  onMount(() => {
    const prevFocus =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;
    acquireOverlay();
    const unregister = router.registerBackHandler(() => {
      if (!vm().busy) props.onDismiss();
      return true;
    });
    if (installBtnRef && !installBtnRef.disabled) {
      installBtnRef.focus();
    } else {
      dialogRef?.focus();
    }
    onCleanup(() => {
      unregister();
      releaseOverlay();
      queueMicrotask(() => {
        if (
          prevFocus?.isConnected &&
          (!document.activeElement || document.activeElement === document.body)
        ) {
          prevFocus.focus();
        }
      });
    });
  });

  const handleKeyDown = (e: KeyboardEvent) => {
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      if (!vm().busy) props.onDismiss();
      return;
    }
    if (e.key !== "Tab" || !dialogRef) return;
    const items = getFocusableElements(dialogRef);
    if (items.length === 0) {
      e.preventDefault();
      return;
    }
    const first = items[0];
    const last = items[items.length - 1];
    const active = document.activeElement;
    if (e.shiftKey) {
      if (active === first || active === dialogRef || !dialogRef.contains(active)) {
        e.preventDefault();
        last.focus();
      }
    } else if (active === last || !dialogRef.contains(active)) {
      e.preventDefault();
      first.focus();
    }
  };

  return (
    <div
      class={styles.backdrop}
      data-focus-zone="overlay"
      onPointerDown={(e) => {
        backdropPointerDown = e.target === e.currentTarget;
      }}
      onClick={(e) => {
        const shouldClose = backdropPointerDown && e.target === e.currentTarget;
        backdropPointerDown = false;
        if (shouldClose && !vm().busy) props.onDismiss();
      }}
    >
      <div
        ref={dialogRef}
        tabIndex={-1}
        class={`${styles.dialog} ${primitiveStyles.surfaceEdge}`}
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        aria-describedby={descId}
        aria-busy={vm().busy}
        data-focus-group="update_dialog_actions"
        onKeyDown={handleKeyDown}
      >
        <div class={styles.header}>
          <span class={styles.brandBadge}><IconBrandMark size={22} /></span>
          <div class={styles.headerText}>
            <h2 id={titleId} class={styles.title}>{vm().title}</h2>
            <p id={descId} class={styles.subtitle}>{vm().subtitle}</p>
          </div>
          <button
            type="button"
            class={styles.closeBtn}
            aria-label="Close update dialog"
            data-focus-id="update-dialog-close"
            disabled={vm().busy}
            onClick={() => props.onDismiss()}
          >
            <IconClose size={16} />
          </button>
        </div>

        <div class={styles.body}>
          <div class={styles.versionStrip}>
            <span class={styles.versionPair}>
              <bdi class={styles.versionCurrent}>{vm().currentVersionLabel}</bdi>
              <span class={styles.versionArrow} aria-hidden="true"><IconArrowForward size={14} /></span>
              <bdi class={styles.versionTarget}>{vm().latestVersionLabel}</bdi>
            </span>
            <span
              class={`${styles.trustBadge} ${vm().trustVerified ? "" : styles.trustBadgeWarn}`}
              title={trustTooltip()}
            >
              <IconShield size={13} />
              <span>{vm().trustLabel}</span>
            </span>
          </div>

          <Show when={vm().releaseNotes}>
            {(notes) => (
              <div class={styles.notesSection}>
                <span class={styles.notesLabel}>What&apos;s new</span>
                <pre class={styles.notesBody}>{notes()}</pre>
              </div>
            )}
          </Show>

          <Show when={vm().busy}>
            <div class={styles.progressPanel}>
              <div class={styles.progressTrack} aria-hidden="true">
                <div class={vm().phase === "restarting" ? styles.progressBarComplete : styles.progressBarIndeterminate} />
              </div>
              <div class={styles.progressStatusRow} role="status" aria-live="polite">
                <Show when={vm().phase === "restarting"} fallback={<LoadingArc size={16} />}>
                  <span class={styles.progressStatusIconSuccess} aria-hidden="true"><IconCheck size={16} /></span>
                </Show>
                <span>{vm().progressStatus}</span>
              </div>
              <Show when={vm().phase === "installing" ? vm().helperNote : null}>
                {(hint) => <p class={styles.progressHint}>{hint()}</p>}
              </Show>
            </div>
          </Show>

          <Show when={!vm().busy ? vm().helperNote : null}>
            {(note) => <p class={styles.helperNote}>{note()}</p>}
          </Show>

          <Show when={!vm().busy ? props.error : null}>
            {(err) => (
              <div class={styles.errorBox} role="alert">
                <span class={styles.errorIcon} aria-hidden="true"><IconAlertTriangle size={16} /></span>
                <div class={styles.errorContent}>
                  <p class={styles.errorMessage}>{err()}</p>
                  <p class={styles.errorHint}>{errorHintText()}</p>
                </div>
              </div>
            )}
          </Show>
        </div>

        <div class={styles.footer}>
          <Show when={canManualDownload()}>
            <button
              type="button"
              class={styles.manualLink}
              data-focus-id="update-dialog-manual"
              onClick={() => {
                const url = vm().safeDownloadUrl;
                if (url) props.onOpenDownloadUrl?.(url);
              }}
            >
              <IconExternalLink size={14} />
              <span>Download manually</span>
            </button>
          </Show>
          <div class={styles.footerActions}>
            <button
              type="button"
              class={styles.btnSecondary}
              data-focus-id="update-dialog-later"
              disabled={vm().busy}
              onClick={() => props.onDismiss()}
            >
              {vm().secondaryLabel}
            </button>
            <button
              ref={installBtnRef}
              type="button"
              class={styles.btnPrimary}
              data-focus-id="update-dialog-install"
              data-loading={vm().busy ? "true" : undefined}
              aria-busy={vm().busy}
              disabled={vm().busy || !vm().trustVerified}
              onClick={() => props.onInstall()}
            >
              <Show when={vm().busy} fallback={<IconDownloadFilled size={17} />}>
                <ButtonSpinner />
              </Show>
              <span>{vm().primaryLabel}</span>
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}

export function UpdateAvailableDialog(props: UpdateAvailableDialogProps) {
  return (
    <Show when={props.open && props.info ? props.info : undefined}>
      {(info) => (
        <Portal>
          <UpdateAvailableDialogContent
            info={info()}
            installing={props.installing}
            restarting={props.restarting}
            statusMessage={props.statusMessage}
            error={props.error}
            onDismiss={props.onDismiss}
            onInstall={props.onInstall}
            onOpenDownloadUrl={props.onOpenDownloadUrl}
          />
        </Portal>
      )}
    </Show>
  );
}
