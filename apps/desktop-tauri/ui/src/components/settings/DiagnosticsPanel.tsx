import { createMemo, createSignal, For, onCleanup, onMount, Show } from "solid-js";
import { IconRefresh, IconSearch, IconTrash } from "../../core/icons";
import { normalizeError } from "../../core/ipc";
import {
  diagnosticsClearLogs,
  diagnosticsExportLogs,
  diagnosticsListLogs,
  type LogEntryDto,
} from "../../core/phase78Ipc";
import { LoadingArc, NuvioChip, NuvioDialog, primitiveStyles, showToast } from "../Primitives";
import styles from "./SettingsPanels.module.css";

const LEVELS = ["ALL", "ERROR", "WARN", "INFO", "DEBUG"] as const;
type LevelFilter = (typeof LEVELS)[number];

export function DiagnosticsPanel() {
  const [logs, setLogs] = createSignal<LogEntryDto[]>([]);
  const [loading, setLoading] = createSignal(true);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [query, setQuery] = createSignal("");
  const [level, setLevel] = createSignal<LevelFilter>("ALL");
  const [lastExportPath, setLastExportPath] = createSignal<string | null>(null);
  const [clearConfirmOpen, setClearConfirmOpen] = createSignal(false);

  let disposed = false;

  const loadLogs = async () => {
    setError(null);
    try {
      const items = await diagnosticsListLogs(500);
      if (!disposed) setLogs(Array.isArray(items) ? items : []);
    } catch (err) {
      if (!disposed) setError(normalizeError(err));
    } finally {
      if (!disposed) setLoading(false);
    }
  };

  onMount(() => {
    void loadLogs();
  });

  onCleanup(() => {
    disposed = true;
  });

  const filteredLogs = createMemo(() => {
    const q = query().trim().toLowerCase();
    const lv = level();
    return logs().filter((entry) => {
      if (lv !== "ALL" && entry.level.toUpperCase() !== lv) return false;
      if (!q) return true;
      return `${entry.target} ${entry.level} ${entry.message}`.toLowerCase().includes(q);
    });
  });

  const handleExport = async () => {
    setBusy(true);
    setError(null);
    try {
      const savedPath = await diagnosticsExportLogs();
      if (disposed) return;
      if (savedPath) {
        setLastExportPath(savedPath);
        showToast("Debug logs exported");
      }
    } catch (err) {
      if (!disposed) setError(normalizeError(err));
    } finally {
      if (!disposed) setBusy(false);
    }
  };

  const handleClear = async () => {
    setClearConfirmOpen(false);
    setBusy(true);
    setError(null);
    try {
      await diagnosticsClearLogs();
      if (!disposed) {
        setLogs([]);
        showToast("Logs cleared");
      }
    } catch (err) {
      if (!disposed) setError(normalizeError(err));
    } finally {
      if (!disposed) setBusy(false);
    }
  };

  const levelClass = (lv: string) => {
    const u = lv.toUpperCase();
    if (u === "ERROR") return styles.logError;
    if (u === "WARN") return styles.logWarn;
    if (u === "INFO") return styles.logInfo;
    return styles.logDebug;
  };

  return (
    <div class={styles.panelStack}>
      <div class={styles.sectionBlock}>
        <span class={styles.sectionLabel}>Runtime Logs</span>
        <section class={`${styles.card} nuvio-card-depth`}>
          <div class={styles.cardHeader}>
            <div style={{ "min-width": 0 }}>
              <h3 class={styles.cardTitle}>Redacted Debug Log Viewer</h3>
              <p class={styles.cardSubtitle}>
                Tokens, API keys, cookies, and auth headers are automatically redacted before display or export.
              </p>
            </div>
            <div class={styles.btnRow}>
              <button
                type="button"
                class={primitiveStyles.btnSecondary}
                disabled={busy()}
                onClick={() => void loadLogs()}
              >
                <IconRefresh size={14} />
                Refresh
              </button>
              <button
                type="button"
                class={primitiveStyles.btnPrimary}
                disabled={busy()}
                onClick={() => void handleExport()}
              >
                Export to File
              </button>
              <button
                type="button"
                class={primitiveStyles.btnDanger}
                disabled={busy() || logs().length === 0}
                onClick={() => setClearConfirmOpen(true)}
              >
                <IconTrash size={14} />
                Clear
              </button>
            </div>
          </div>

          <Show when={error()}>
            {(msg) => (
              <div class={styles.errorBox} role="alert">
                {msg()}
              </div>
            )}
          </Show>

          <Show when={lastExportPath()}>
            {(p) => <div class={styles.noticeBox}>Saved log bundle to: {p()}</div>}
          </Show>

          <div class={styles.btnRow}>
            <div class={styles.searchFieldWrap}>
              <span class={styles.searchFieldIcon}>
                <IconSearch size={15} />
              </span>
              <input
                type="search"
                class={`${styles.input} ${styles.searchFieldInput}`}
                aria-label="Filter logs"
                placeholder="Search target or message…"
                value={query()}
                onInput={(e) => setQuery(e.currentTarget.value)}
              />
            </div>
            <div class={styles.btnRow} role="group" aria-label="Log level filter">
              <For each={LEVELS}>
                {(lv) => (
                  <NuvioChip active={level() === lv} onClick={() => setLevel(lv)}>
                    {lv}
                  </NuvioChip>
                )}
              </For>
            </div>
          </div>

          <div class={styles.logMetaBar}>
            <span>
              Showing {filteredLogs().length} of {logs().length} entries
            </span>
            <span>Level: {level()}</span>
          </div>

          <Show
            when={!loading()}
            fallback={
              <div style={{ display: "flex", "justify-content": "center", padding: "32px" }}>
                <LoadingArc size={24} />
              </div>
            }
          >
            <div class={styles.logViewport} role="log" aria-live="polite">
              <Show
                when={filteredLogs().length > 0}
                fallback={
                  <p
                    class={styles.cardSubtitle}
                    style={{ padding: "24px", "text-align": "center" }}
                  >
                    No matching log entries.
                  </p>
                }
              >
                <For each={filteredLogs()}>
                  {(entry) => (
                    <div class={styles.logLine}>
                      <span class={styles.logTime}>
                        {entry.timestamp.slice(11, 19) || entry.timestamp}
                      </span>
                      <span class={`${styles.logLevel} ${levelClass(entry.level)}`}>
                        {entry.level.toUpperCase()}
                      </span>
                      <span class={styles.logMsg}>
                        <span class={styles.logTarget}>[{entry.target}]</span> {entry.message}
                      </span>
                    </div>
                  )}
                </For>
              </Show>
            </div>
          </Show>
        </section>
      </div>

      <NuvioDialog
        open={clearConfirmOpen()}
        title="Clear debug logs?"
        onClose={() => setClearConfirmOpen(false)}
        actions={
          <>
            <button
              type="button"
              class={primitiveStyles.btnSecondary}
              onClick={() => setClearConfirmOpen(false)}
            >
              Cancel
            </button>
            <button
              type="button"
              class={primitiveStyles.btnDanger}
              onClick={() => void handleClear()}
            >
              Clear Logs
            </button>
          </>
        }
      >
        <p class="type-body-medium" style={{ margin: 0, color: "var(--text-secondary)" }}>
          Removes all buffered runtime log entries from this session.
        </p>
      </NuvioDialog>
    </div>
  );
}
