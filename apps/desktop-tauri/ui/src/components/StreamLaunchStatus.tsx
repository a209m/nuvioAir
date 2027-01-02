import { Show } from "solid-js";
import type {
  FormattedStreamError,
  StreamLaunchViewModel,
} from "../core/streamLaunchHelpers";
import { LoadingArc } from "./Primitives";
import styles from "./StreamLaunchStatus.module.css";

export interface StreamLaunchStatusProps {
  activeView: StreamLaunchViewModel | null;
  streamLabel: string | null;
  error: FormattedStreamError | null;
  onCancel: () => void;
  onRetry?: () => void;
  onDismissError: () => void;
}

export function StreamLaunchStatus(props: StreamLaunchStatusProps) {
  return (
    <Show when={props.activeView || props.error}>
      <div class={styles.container}>
        <Show when={props.activeView}>
          {(view) => (
            <div class={styles.statusCard} role="status" aria-live="polite">
              <div class={styles.statusRow}>
                <span class={styles.spinnerSlot} aria-hidden="true">
                  <LoadingArc size={22} />
                </span>
                <div class={styles.copyCol}>
                  <span class={styles.headline}>{view().headline}</span>
                  <Show when={props.streamLabel}>
                    {(label) => <span class={styles.streamLabel}>{label()}</span>}
                  </Show>
                  <span class={styles.detail}>{view().detail}</span>
                  <Show when={view().hint}>
                    {(hint) => <span class={styles.hint}>{hint()}</span>}
                  </Show>
                </div>
                <button
                  type="button"
                  class={styles.actionBtn}
                  data-focus-id="streams-cancel-launch"
                  onClick={props.onCancel}
                >
                  Cancel
                </button>
              </div>
              <div class={styles.progressTrack} aria-hidden="true">
                <Show
                  when={view().progressPct != null}
                  fallback={<div class={styles.progressIndeterminate} />}
                >
                  <div
                    class={styles.progressFill}
                    style={{ width: `${Math.min(100, Math.max(0, view().progressPct ?? 0))}%` }}
                  />
                </Show>
              </div>
            </div>
          )}
        </Show>

        <Show when={!props.activeView && props.error}>
          {(err) => (
            <div class={styles.errorCard} role="alert">
              <div class={styles.errorCopy}>
                <span class={styles.errorTitle}>{err().title}</span>
                <span class={styles.errorDetail}>{err().detail}</span>
              </div>
              <div class={styles.errorActions}>
                <Show when={err().canRetry && props.onRetry}>
                  <button
                    type="button"
                    class={styles.actionBtn}
                    data-focus-id="streams-retry-launch"
                    onClick={() => props.onRetry?.()}
                  >
                    Retry
                  </button>
                </Show>
                <button
                  type="button"
                  class={styles.actionBtn}
                  data-focus-id="streams-dismiss-error"
                  onClick={props.onDismissError}
                >
                  Dismiss
                </button>
              </div>
            </div>
          )}
        </Show>
      </div>
    </Show>
  );
}
