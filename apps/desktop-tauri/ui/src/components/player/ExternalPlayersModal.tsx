import { createSignal, For, onCleanup, onMount, Show } from "solid-js";
import { IconClose, IconExternalLink, IconFolder } from "../../core/icons";
import {
  describePlayerError,
  playerIpc,
  type ExternalPlayerInfo,
} from "../../core/playerIpc";
import styles from "./PlayerModals.module.css";

interface ExternalPlayersModalProps {
  sourceUrl: string;
  title?: string;
  positionMs: number;
  subtitles?: string[];
  headers?: Record<string, string>;
  hasClearKey?: boolean;
  contentId?: string | null;
  contentType?: string | null;
  season?: number | null;
  episode?: number | null;
  onNotify: (msg: string) => void;
  onClose: () => void;
}

export function ExternalPlayersModal(props: ExternalPlayersModalProps) {
  const [players, setPlayers] = createSignal<ExternalPlayerInfo[]>([]);
  const [selectedId, setSelectedId] = createSignal<string | null>(null);
  const [customPath, setCustomPath] = createSignal("");
  const [loading, setLoading] = createSignal(true);
  const [savingCustom, setSavingCustom] = createSignal(false);
  const [launching, setLaunching] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  let disposed = false;

  const applyPlayersList = (list: ExternalPlayerInfo[], preferCustom = false) => {
    const safeList = Array.isArray(list) ? list : [];
    setPlayers(safeList);
    const customEntry = safeList.find((p) => p.kind === "custom");
    setCustomPath(customEntry?.executable_path ?? "");
    if (preferCustom && customEntry) {
      setSelectedId(customEntry.id);
      return;
    }
    const current = selectedId();
    if (current && safeList.some((p) => p.id === current)) return;
    setSelectedId(safeList.find((p) => p.available)?.id ?? safeList[0]?.id ?? null);
  };

  const loadPlayers = async () => {
    setLoading(true);
    setError(null);
    try {
      const list = await playerIpc.externalPlayersList();
      if (disposed) return;
      applyPlayersList(list);
    } catch (err) {
      if (!disposed) setError(describePlayerError(err));
    } finally {
      if (!disposed) setLoading(false);
    }
  };

  onMount(() => {
    void loadPlayers();
  });

  onCleanup(() => {
    disposed = true;
  });

  const saveCustomPath = async (rawPath: string | null) => {
    const normalized = rawPath?.trim() || null;
    setSavingCustom(true);
    setError(null);
    try {
      const updated = await playerIpc.externalPlayersSetCustom(normalized);
      if (disposed) return;
      applyPlayersList(updated, Boolean(normalized));
      props.onNotify(normalized ? "Custom player saved" : "Custom player cleared");
    } catch (err) {
      if (!disposed) setError(describePlayerError(err));
    } finally {
      if (!disposed) setSavingCustom(false);
    }
  };

  const handlePickCustom = async () => {
    setError(null);
    try {
      const picked = await playerIpc.externalPlayerPickCustom();
      if (disposed || !picked) return;
      await saveCustomPath(picked);
    } catch (err) {
      if (!disposed) setError(describePlayerError(err));
    }
  };

  const handleLaunch = async (playerId: string) => {
    if (!props.sourceUrl.trim()) {
      setError("No active stream URL to hand off.");
      return;
    }
    const player = players().find((p) => p.id === playerId);
    if (!player) {
      setError("Selected external player is no longer available.");
      return;
    }
    setLaunching(true);
    setError(null);
    try {
      const plan = await playerIpc.externalPlayerLaunch({
        kind: player.kind,
        source_url: props.sourceUrl,
        title: props.title ?? null,
        start_position_ms: props.positionMs > 0 ? Math.round(props.positionMs) : null,
        subtitles: props.subtitles ?? [],
        headers: props.headers ?? {},
        custom_executable:
          player.kind === "custom" ? customPath().trim() || player.executable_path : null,
        has_clear_key: Boolean(props.hasClearKey),
        content_id: props.contentId ?? null,
        content_type: props.contentType ?? null,
        season: props.season ?? null,
        episode: props.episode ?? null,
      });
      if (!disposed) {
        props.onNotify(`Launched ${plan.executable.split(/[\\/]/).pop() || "external player"}`);
        props.onClose();
      }
    } catch (err) {
      if (!disposed) setError(describePlayerError(err));
    } finally {
      if (!disposed) setLaunching(false);
    }
  };

  return (
    <div
      class={styles.sideBackdrop}
      role="dialog"
      aria-modal="true"
      aria-label="Open in external player"
      onClick={(e) => {
        if (e.target === e.currentTarget) props.onClose();
      }}
    >
      <div class={styles.sidePanel}>
        <div class={styles.panelHeader}>
          <h2 class={styles.panelTitle}>External Player</h2>
          <button type="button" class={styles.btn} onClick={props.onClose}>
            <IconClose size={14} />
            <span>Close</span>
          </button>
        </div>

        <Show when={loading()}>
          <div class={styles.emptyText}>Scanning installed players…</div>
        </Show>

        <Show when={!loading()}>
          <div class={styles.scrollList} style={{ "max-height": "280px" }}>
            <For each={players()}>
              {(p) => (
                <button
                  type="button"
                  class={`${styles.listRow} ${selectedId() === p.id ? styles.listRowActive : ""}`}
                  onClick={() => setSelectedId(p.id)}
                >
                  <div class={styles.listRowText}>
                    <span class={styles.listRowPrimary}>{p.name}</span>
                    <span class={styles.listRowMeta}>{p.executable_path ?? "Not configured"}</span>
                  </div>
                  <Show when={p.supports_ipc}>
                    <span class={styles.badgeAccent}>IPC Sync</span>
                  </Show>
                </button>
              )}
            </For>
            <Show when={players().length === 0}>
              <div class={styles.emptyText}>
                No external players discovered automatically. Pick a custom executable below.
              </div>
            </Show>
          </div>
        </Show>

        <div class={styles.sectionBox}>
          <span class={styles.fieldLabel}>Custom Executable Path</span>
          <div class={styles.rowBetween}>
            <input
              type="text"
              class={styles.textInput}
              placeholder="Path to player executable"
              value={customPath()}
              onInput={(e) => setCustomPath(e.currentTarget.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") void saveCustomPath(customPath());
              }}
            />
            <button
              type="button"
              class={styles.btn}
              disabled={savingCustom()}
              onClick={() => void saveCustomPath(customPath())}
            >
              {savingCustom() ? "Saving…" : "Save"}
            </button>
          </div>
        </div>

        <Show when={error()}>
          {(err) => <div class={styles.errorText}>{err()}</div>}
        </Show>

        <div class={styles.rowBetween}>
          <button
            type="button"
            class={styles.btn}
            disabled={savingCustom()}
            onClick={() => void handlePickCustom()}
          >
            <IconFolder size={14} />
            <span>Choose Custom Executable…</span>
          </button>
          <button
            type="button"
            class={`${styles.btn} ${styles.btnPrimary}`}
            disabled={!selectedId() || launching()}
            onClick={() => {
              const id = selectedId();
              if (id) void handleLaunch(id);
            }}
          >
            <IconExternalLink size={14} />
            <span>{launching() ? "Launching…" : "Launch"}</span>
          </button>
        </div>
      </div>
    </div>
  );
}
