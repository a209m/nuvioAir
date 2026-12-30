import { createMemo, createSignal, For, onCleanup, onMount, Show } from "solid-js";
import {
  LoadingArc,
  NuvioDialog,
  NuvioScreen,
  primitiveStyles,
  showToast,
} from "../components/Primitives";
import {
  IconClose,
  IconDownloadFilled,
  IconFolderFilled,
  IconPause,
  IconPlay,
  IconRefresh,
  IconTrash,
} from "../core/icons";
import { isTauriRuntime, normalizeError } from "../core/ipc";
import {
  formatBytes,
  formatEtaSeconds,
  formatTransferRate,
  mediaEnginesIpc,
  type DownloadItemDto,
  type DownloadProgressEventDto,
} from "../core/mediaEnginesIpc";
import { router } from "../core/router";
import styles from "./DownloadsScreen.module.css";

function episodeCode(item: DownloadItemDto): string | null {
  const s = item.meta.season_number;
  const e = item.meta.episode_number;
  if (s == null || e == null) return null;
  return `S${String(s).padStart(2, "0")}E${String(e).padStart(2, "0")}`;
}

function progressFraction(item: DownloadItemDto): number {
  if (item.status === "Completed") return 1;
  if (!item.total_bytes || item.total_bytes <= 0) return 0;
  return Math.min(1, Math.max(0, item.downloaded_bytes / item.total_bytes));
}

function TransferRingButton(props: {
  item: DownloadItemDto;
  disabled: boolean;
  onClick: () => void;
}) {
  const radius = 15;
  const circumference = 2 * Math.PI * radius;
  const isFailed = () => props.item.status === "Failed" || props.item.status === "Cancelled";
  const isDownloading = () => props.item.status === "Downloading";
  const pct = () => progressFraction(props.item);
  const offset = () => circumference * (1 - pct());

  return (
    <button
      type="button"
      class={styles.ringBtn}
      disabled={props.disabled}
      aria-label={
        isFailed()
          ? `Retry ${props.item.meta.title}`
          : isDownloading() || props.item.status === "Queued"
            ? `Pause ${props.item.meta.title}`
            : `Resume ${props.item.meta.title}`
      }
      onClick={props.onClick}
    >
      <Show
        when={!isFailed()}
        fallback={<IconRefresh size={20} class={styles.ringRetryIcon} />}
      >
        <div class={styles.ringWrap}>
          <svg width="32" height="32" viewBox="0 0 32 32" class={styles.ringSvg} aria-hidden="true">
            <circle
              cx="16"
              cy="16"
              r={radius}
              fill="none"
              stroke="var(--border-strong)"
              stroke-width="2"
            />
            <circle
              cx="16"
              cy="16"
              r={radius}
              fill="none"
              stroke={isDownloading() ? "var(--accent)" : "var(--text-muted)"}
              stroke-width="2"
              stroke-linecap="round"
              stroke-dasharray={`${circumference}`}
              stroke-dashoffset={`${offset()}`}
            />
          </svg>
          <span class={styles.ringCenterIcon}>
            <Show when={isDownloading() || props.item.status === "Queued"} fallback={<IconPlay size={14} />}>
              <IconPause size={14} />
            </Show>
          </span>
        </div>
      </Show>
    </button>
  );
}

export function DownloadsScreen(props: {
  showId?: string;
  onToggleFullscreen?: () => void;
  onPlayLocal?: (item: DownloadItemDto) => void;
}) {
  const [items, setItems] = createSignal<DownloadItemDto[]>([]);
  const [loading, setLoading] = createSignal(true);
  const [error, setError] = createSignal<string | null>(null);
  const [busyId, setBusyId] = createSignal<string | null>(null);
  const [removeTarget, setRemoveTarget] = createSignal<DownloadItemDto | null>(null);

  let disposed = false;
  let loadSeq = 0;

  onCleanup(() => {
    disposed = true;
  });

  const applyProgress = (ev: DownloadProgressEventDto) => {
    if (disposed) return;
    setItems((prev) => {
      const idx = prev.findIndex((i) => i.id === ev.id);
      if (idx < 0) return prev;
      const cur = prev[idx]!;
      const next = [...prev];
      next[idx] = {
        ...cur,
        status: ev.status,
        downloaded_bytes: ev.downloaded_bytes,
        total_bytes: ev.total_bytes ?? cur.total_bytes,
        speed_bytes_per_sec: ev.speed_bytes_per_sec,
        meta:
          ev.error_message !== undefined
            ? { ...cur.meta, error_message: ev.error_message }
            : cur.meta,
      };
      return next;
    });
  };

  const loadDownloads = async () => {
    const seq = ++loadSeq;
    if (!isTauriRuntime()) {
      setLoading(false);
      return;
    }
    setLoading(true);
    setError(null);
    try {
      const list = await mediaEnginesIpc.downloadsList();
      if (disposed || seq !== loadSeq) return;
      setItems(list);
    } catch (err) {
      if (disposed || seq !== loadSeq) return;
      setError(normalizeError(err));
    } finally {
      if (!disposed && seq === loadSeq) setLoading(false);
    }
  };

  onMount(() => {
    void loadDownloads();
    if (!isTauriRuntime()) return;
    let unsubProgress: (() => void) | undefined;
    void mediaEnginesIpc
      .downloadsSubscribeProgress(applyProgress)
      .then((unsub) => {
        if (disposed) unsub();
        else unsubProgress = unsub;
      })
      .catch((err) => {
        if (!disposed) setError(normalizeError(err));
      });
    onCleanup(() => {
      unsubProgress?.();
      unsubProgress = undefined;
    });
  });

  const scopedItems = createMemo(() => {
    const targetShow = props.showId ?? null;
    if (!targetShow) return items();
    return items().filter((i) => i.meta.parent_meta_id === targetShow);
  });

  const activeItems = createMemo(() =>
    scopedItems().filter((i) => i.status !== "Completed"),
  );
  const completedItems = createMemo(() =>
    scopedItems().filter((i) => i.status === "Completed"),
  );

  const summaryText = createMemo(() => {
    const list = scopedItems();
    const titles = new Set(list.map((i) => i.meta.parent_meta_id)).size;
    const totalBytes = list.reduce((acc, i) => acc + i.downloaded_bytes, 0);
    return `${titles} ${titles === 1 ? "title" : "titles"} · ${formatBytes(totalBytes)}`;
  });

  const runAction = async (
    id: string,
    op: () => Promise<DownloadItemDto[]>,
    successMsg?: string,
  ) => {
    setBusyId(id);
    setError(null);
    try {
      const next = await op();
      if (disposed) return;
      setItems(next);
      if (successMsg) showToast(successMsg);
    } catch (err) {
      if (!disposed) setError(normalizeError(err));
    } finally {
      if (!disposed) setBusyId(null);
    }
  };

  const pauseOrResumeAll = async () => {
    const actives = activeItems();
    const hasDownloading = actives.some((i) => i.status === "Downloading");
    for (const item of actives) {
      if (hasDownloading && item.status === "Downloading") {
        await runAction(item.id, () => mediaEnginesIpc.downloadsPause(item.id));
      } else if (!hasDownloading && item.status === "Paused") {
        await runAction(item.id, () => mediaEnginesIpc.downloadsResume(item.id));
      }
    }
  };

  const handleOpenFolder = async () => {
    if (!isTauriRuntime()) {
      showToast("Opening downloads folder requires the desktop runtime");
      return;
    }
    setError(null);
    try {
      await mediaEnginesIpc.downloadsOpenFolder();
    } catch (err) {
      if (!disposed) setError(normalizeError(err));
    }
  };

  const confirmRemove = async () => {
    const target = removeTarget();
    if (!target) return;
    setRemoveTarget(null);
    await runAction(
      target.id,
      () => mediaEnginesIpc.downloadsRemove(target.id),
      `Removed ${target.meta.title}`,
    );
  };

  const handlePlayOffline = (item: DownloadItemDto) => {
    if (props.onPlayLocal) {
      props.onPlayLocal(item);
      return;
    }
    showToast(`Offline file ready: ${item.meta.title}`);
  };

  const renderArtwork = (item: DownloadItemDto) => {
    const isEp = item.meta.season_number != null && item.meta.episode_number != null;
    return (
      <div class={isEp ? styles.thumb96 : styles.poster48} aria-hidden="true">
        <IconPlay size={isEp ? 18 : 16} />
      </div>
    );
  };

  return (
    <NuvioScreen
      title="Downloads"
      onBack={() => router.pop()}
      onToggleFullscreen={props.onToggleFullscreen}
      actions={
        <>
          <button
            type="button"
            class={`${primitiveStyles.iconActionBtn} ${
              scopedItems().length === 0 ? styles.folderDimmed : ""
            }`}
            data-focus-id="downloads-open-folder"
            aria-label="Open downloads folder"
            title="Open Downloads Folder"
            onClick={() => void handleOpenFolder()}
          >
            <IconFolderFilled size={20} />
          </button>
          <Show when={scopedItems().length > 0}>
            <button
              type="button"
              class={primitiveStyles.iconActionBtn}
              data-focus-id="downloads-refresh"
              aria-label="Refresh downloads"
              title="Refresh"
              disabled={loading()}
              onClick={() => void loadDownloads()}
            >
              <IconRefresh size={20} />
            </button>
          </Show>
        </>
      }
    >
      <div class={styles.root} data-focus-group="downloads_root">
        <Show when={error()}>
          {(msg) => (
            <div class={styles.errorBox} role="alert">
              {msg()}
            </div>
          )}
        </Show>

        <Show when={!loading()} fallback={<LoadingArc size={28} />}>
          <Show
            when={scopedItems().length > 0}
            fallback={
              <div class={styles.emptyState}>
                <span class={styles.emptyIconCircle} aria-hidden="true">
                  <IconDownloadFilled size={24} />
                </span>
                <h2 class={styles.emptyTitle}>No downloads yet</h2>
                <p class={styles.emptyMessage}>
                  Long-press a stream and choose Download file to watch it offline.
                </p>
              </div>
            }
          >
            <p class={styles.summaryText}>{summaryText()}</p>

            <Show when={activeItems().length > 0}>
              <section class={styles.section}>
                <div class={styles.sectionHeader}>
                  <h2 class="type-title-medium">Active</h2>
                  <Show when={activeItems().length >= 2}>
                    <button
                      type="button"
                      class={styles.sectionActionBtn}
                      onClick={() => void pauseOrResumeAll()}
                    >
                      {activeItems().some((i) => i.status === "Downloading")
                        ? "Pause all"
                        : "Resume all"}
                    </button>
                  </Show>
                </div>

                <For each={activeItems()}>
                  {(item) => {
                    const ep = () => episodeCode(item);
                    const pct = () => Math.round(progressFraction(item) * 100);
                    const remaining = () =>
                      item.total_bytes != null
                        ? Math.max(0, item.total_bytes - item.downloaded_bytes)
                        : null;
                    const metaLine = () => {
                      const parts = [
                        `${formatBytes(item.downloaded_bytes)}${
                          item.total_bytes != null ? ` / ${formatBytes(item.total_bytes)}` : ""
                        }`,
                        item.total_bytes != null ? `${pct()}%` : null,
                        item.status === "Downloading"
                          ? `${formatTransferRate(item.speed_bytes_per_sec)} · ${formatEtaSeconds(
                              remaining(),
                              item.speed_bytes_per_sec,
                            )}`
                          : item.status,
                      ].filter(Boolean);
                      return parts.join(" · ");
                    };

                    return (
                      <div class={styles.row}>
                        {renderArtwork(item)}
                        <div class={styles.rowBody}>
                          <div class={styles.rowTitle}>
                            {item.meta.title}
                            <Show when={ep()}>{(c) => ` · ${c()}`}</Show>
                          </div>
                          <div class={styles.rowSubtitle}>{metaLine()}</div>
                          <Show when={item.meta.error_message}>
                            {(msg) => <div class={styles.rowError}>{msg()}</div>}
                          </Show>
                        </div>
                        <div class={styles.rowTrailing}>
                          <TransferRingButton
                            item={item}
                            disabled={busyId() === item.id}
                            onClick={() => {
                              if (item.status === "Downloading" || item.status === "Queued") {
                                void runAction(item.id, () => mediaEnginesIpc.downloadsPause(item.id));
                              } else if (item.status === "Paused") {
                                void runAction(item.id, () => mediaEnginesIpc.downloadsResume(item.id));
                              } else {
                                void runAction(item.id, () => mediaEnginesIpc.downloadsRetry(item.id));
                              }
                            }}
                          />
                          <Show when={item.status !== "Failed" && item.status !== "Cancelled"}>
                            <button
                              type="button"
                              class={styles.trailingIconBtn}
                              aria-label={`Cancel ${item.meta.title}`}
                              disabled={busyId() === item.id}
                              onClick={() =>
                                void runAction(item.id, () => mediaEnginesIpc.downloadsCancel(item.id))
                              }
                            >
                              <IconClose size={18} />
                            </button>
                          </Show>
                          <button
                            type="button"
                            class={`${styles.trailingIconBtn} ${styles.trailingDanger}`}
                            aria-label={`Remove ${item.meta.title}`}
                            disabled={busyId() === item.id}
                            onClick={() => setRemoveTarget(item)}
                          >
                            <IconTrash size={18} />
                          </button>
                        </div>
                      </div>
                    );
                  }}
                </For>
              </section>
            </Show>

            <Show when={completedItems().length > 0}>
              <section class={styles.section}>
                <div class={styles.sectionHeader}>
                  <h2 class="type-title-medium">Downloaded</h2>
                </div>

                <For each={completedItems()}>
                  {(item) => {
                    const ep = () => episodeCode(item);
                    const subCount = () =>
                      item.bundled_subtitles_count ?? item.meta.source_subtitles.length;
                    const subtitle = () =>
                      [
                        item.meta.episode_title || item.meta.provider_name || null,
                        formatBytes(item.downloaded_bytes),
                        subCount() > 0 ? `${subCount()} sub` : null,
                      ]
                        .filter(Boolean)
                        .join(" · ");

                    return (
                      <div
                        class={styles.row}
                        role="button"
                        tabIndex={0}
                        data-focus-id={`dl-play-${item.id}`}
                        onClick={() => handlePlayOffline(item)}
                        onKeyDown={(e) => {
                          if (e.key === "Enter" || e.key === " ") {
                            e.preventDefault();
                            handlePlayOffline(item);
                          }
                        }}
                      >
                        {renderArtwork(item)}
                        <div class={styles.rowBody}>
                          <div class={styles.rowTitle}>
                            {item.meta.title}
                            <Show when={ep()}>{(c) => ` · ${c()}`}</Show>
                          </div>
                          <div class={styles.rowSubtitle}>{subtitle()}</div>
                        </div>
                        <button
                          type="button"
                          class={`${styles.trailingIconBtn} ${styles.trailingDanger}`}
                          aria-label={`Remove ${item.meta.title}`}
                          disabled={busyId() === item.id}
                          onClick={(e) => {
                            e.stopPropagation();
                            setRemoveTarget(item);
                          }}
                        >
                          <IconTrash size={18} />
                        </button>
                      </div>
                    );
                  }}
                </For>
              </section>
            </Show>
          </Show>
        </Show>
      </div>

      {/* Remove confirmation noting .subtitles/ sidecar cleanup */}
      <NuvioDialog
        open={removeTarget() != null}
        title="Remove Download"
        onClose={() => setRemoveTarget(null)}
        actions={
          <>
            <button
              type="button"
              class={primitiveStyles.btnSecondary}
              onClick={() => setRemoveTarget(null)}
            >
              Cancel
            </button>
            <button
              type="button"
              class={primitiveStyles.btnDanger}
              data-focus-id="dl-remove-confirm"
              onClick={() => void confirmRemove()}
            >
              Delete Files
            </button>
          </>
        }
      >
        <p class="nuvio-body-md" style={{ margin: 0, color: "var(--text-secondary)" }}>
          Remove <strong>{removeTarget()?.meta.title}</strong> from this device?
        </p>
        <div class={styles.warnCallout}>
          This permanently deletes the downloaded media file, any partial <code>.part</code> data,
          and its bundled <code>.subtitles/</code> sidecar folder.
        </div>
      </NuvioDialog>
    </NuvioScreen>
  );
}
