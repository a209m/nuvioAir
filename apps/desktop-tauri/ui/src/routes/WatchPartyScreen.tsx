import {
  createEffect,
  createMemo,
  createSignal,
  For,
  onCleanup,
  onMount,
  Show,
} from "solid-js";
import {
  LoadingArc,
  NuvioChip,
  NuvioDialog,
  NuvioScreen,
  primitiveStyles,
  showToast,
} from "../components/Primitives";
import { IconCopy, IconPlus, IconShield } from "../core/icons";
import { ipc, isTauriRuntime, normalizeError, protocolUrl } from "../core/ipc";
import { resolveMediaAssetUrl } from "../core/phase2Helpers";
import {
  buildPartyInviteMessage,
  formatDriftBadge,
  formatPartyCode,
  isOwnPartyChatMessage,
  normalizePartyCode,
  onPartyChat,
  onPartyNotice,
  onPartyState,
  PARTY_CHAT_HISTORY_CAP,
  PARTY_CHAT_MAX_CODE_POINTS,
  PARTY_DEFAULT_MAX_MEMBERS,
  PARTY_MAX_MEMBERS,
  PARTY_MIN_MEMBERS,
  partyCreate,
  partyFetchChat,
  partyGetState,
  partyJoin,
  partyKickMember,
  partyLeave,
  partySendChat,
  partySetHostOnly,
  partySetSharing,
  sanitizePartyCodeInput,
  validatePartyChatMessage,
  type PartyChatMessageDto,
  type PartyMediaDto,
  type PartyMemberDto,
  type PartySharedStreamDto,
  type WatchPartyStateDto,
} from "../core/phase78Ipc";
import styles from "./WatchPartyScreen.module.css";

const IconArrowUp = () => (
  <svg width="22" height="22" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
    <path d="M11 19V7.83l-4.88 4.88c-.39.39-1.03.39-1.41 0-.39-.39-.39-1.02 0-1.41l6.59-6.59c.39-.39 1.02-.39 1.41 0l6.59 6.59c.39.39.39 1.02 0 1.41-.39.39-1.02.39-1.41 0L13 7.83V19c0 .55-.45 1-1 1s-1-.45-1-1Z" />
  </svg>
);

const IconChatOutline = () => (
  <svg width="32" height="32" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
    <path
      fill-rule="evenodd"
      d="M20 2H4c-1.1 0-2 .9-2 2v17.59c0 .89 1.08 1.34 1.71.71L6 18h14c1.1 0 2-.9 2-2V4c0-1.1-.9-2-2-2ZM20 16H6l-2 2V4h16v12Z"
    />
  </svg>
);

const IconLockSmall = () => (
  <svg width="16" height="16" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
    <path d="M18 8h-1V6c0-2.76-2.24-5-5-5S7 3.24 7 6v2H6c-1.1 0-2 .9-2 2v10c0 1.1.9 2 2 2h12c1.1 0 2-.9 2-2V10c0-1.1-.9-2-2-2zm-6 9c-1.1 0-2-.9-2-2s.9-2 2-2 2 .9 2 2-.9 2-2 2zm3.1-9H8.9V6c0-1.71 1.39-3.1 3.1-3.1 1.71 0 3.1 1.39 3.1 3.1v2z" />
  </svg>
);

export interface WatchPartyScreenProps {
  initialCode?: string;
  isCustomServer?: boolean;
  onOpenPartyMedia?: (
    media: PartyMediaDto,
    sharedStream?: PartySharedStreamDto | null,
  ) => void;
  onBack?: () => void;
  onToggleFullscreen?: () => void;
}

const MAX_MEMBER_OPTIONS: readonly number[] = Array.from(
  { length: PARTY_MAX_MEMBERS - PARTY_MIN_MEMBERS + 1 },
  (_, i) => PARTY_MIN_MEMBERS + i,
);

const TIME_GAP_MS = 10 * 60 * 1000;

function mergeChatHistory(
  existing: readonly PartyChatMessageDto[],
  incoming: readonly PartyChatMessageDto[],
): PartyChatMessageDto[] {
  const byClientId = new Map<string, PartyChatMessageDto>();
  for (const msg of existing) {
    byClientId.set(msg.client_id || msg.id, msg);
  }
  for (const msg of incoming) {
    const key = msg.client_id || msg.id;
    const prev = byClientId.get(key);
    if (!prev || prev.pending || !msg.pending) {
      byClientId.set(key, msg);
    }
  }
  return Array.from(byClientId.values())
    .sort((a, b) => a.created_at_ms - b.created_at_ms)
    .slice(-PARTY_CHAT_HISTORY_CAP);
}

interface GroupedChatRow {
  message: PartyChatMessageDto;
  mine: boolean;
  startsGroup: boolean;
  endsGroup: boolean;
  showTime: boolean;
}

/* Exact PartyChatContent.kt:101-118 grouping logic */
function groupChatRows(
  messages: readonly PartyChatMessageDto[],
  selfMemberId?: string | null,
): GroupedChatRow[] {
  return messages.map((message, index) => {
    const prev = index > 0 ? messages[index - 1] : null;
    const next = index < messages.length - 1 ? messages[index + 1] : null;
    const mine = isOwnPartyChatMessage(message, selfMemberId);
    const author = mine ? "" : message.user_id;
    const prevAuthor = prev ? (isOwnPartyChatMessage(prev, selfMemberId) ? "" : prev.user_id) : null;
    const nextAuthor = next ? (isOwnPartyChatMessage(next, selfMemberId) ? "" : next.user_id) : null;
    const showTime = !prev || message.created_at_ms - prev.created_at_ms > TIME_GAP_MS;
    const nextShowsTime = Boolean(next && next.created_at_ms - message.created_at_ms > TIME_GAP_MS);
    return {
      message,
      mine,
      startsGroup: showTime || prevAuthor !== author,
      endsGroup: !next || nextShowsTime || nextAuthor !== author,
      showTime,
    };
  });
}

function formatMessageTime(ms: number): string {
  try {
    return new Intl.DateTimeFormat(undefined, {
      hour: "2-digit",
      minute: "2-digit",
    }).format(new Date(ms));
  } catch {
    return "";
  }
}

function formatPlaybackPos(ms: number): string {
  const totalSec = Math.max(0, Math.floor(ms / 1000));
  const h = Math.floor(totalSec / 3600);
  const m = Math.floor((totalSec % 3600) / 60);
  const s = totalSec % 60;
  if (h > 0) return `${h}:${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
  return `${m}:${String(s).padStart(2, "0")}`;
}

type ConfirmAction =
  | null
  | { kind: "leave" }
  | { kind: "kick"; member: PartyMemberDto };

export function WatchPartyScreen(props: WatchPartyScreenProps) {
  const [party, setParty] = createSignal<WatchPartyStateDto | null>(null);
  const [messages, setMessages] = createSignal<PartyChatMessageDto[]>([]);
  const [activeTab, setActiveTab] = createSignal<"party" | "chat">("party");
  const [seenCount, setSeenCount] = createSignal(0);
  const [loading, setLoading] = createSignal(true);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);

  const [maxMembers, setMaxMembers] = createSignal<number>(PARTY_DEFAULT_MAX_MEMBERS);
  const [joinCodeRaw, setJoinCodeRaw] = createSignal<string>(
    props.initialCode ? sanitizePartyCodeInput(props.initialCode) : "",
  );
  const [chatDraft, setChatDraft] = createSignal("");
  const [chatSending, setChatSending] = createSignal(false);
  const [confirmAction, setConfirmAction] = createSignal<ConfirmAction>(null);
  const [createDialogOpen, setCreateDialogOpen] = createSignal(false);
  const [codeFocused, setCodeFocused] = createSignal(false);
  const [failedAvatars, setFailedAvatars] = createSignal<ReadonlySet<string>>(new Set());

  let chatListEl: HTMLDivElement | undefined;
  let codeInputRef: HTMLInputElement | undefined;
  let disposed = false;
  let pendingClientSeq = 0;
  let lastAutoJoinedCode: string | null = null;

  const resolvePartyAvatar = (raw: string | null | undefined): string | null => {
    const resolved = resolveMediaAssetUrl(raw, (p) => protocolUrl("nuvio-asset", p));
    if (!resolved || failedAvatars().has(resolved)) return null;
    return resolved;
  };

  const markAvatarFailed = (url: string) => {
    setFailedAvatars((prev) => {
      if (prev.has(url)) return prev;
      const next = new Set(prev);
      next.add(url);
      return next;
    });
  };

  const applyPartyState = (next: WatchPartyStateDto) => {
    setParty(next);
    if (Array.isArray(next.messages) && next.messages.length > 0) {
      setMessages((prev) => mergeChatHistory(prev, next.messages));
    } else if (!next.active) {
      setMessages([]);
      setSeenCount(0);
      setActiveTab("party");
    }
  };

  createEffect(() => {
    if (props.initialCode) {
      setJoinCodeRaw(sanitizePartyCodeInput(props.initialCode));
    }
  });

  createEffect(() => {
    const count = messages().length;
    if (activeTab() === "chat") {
      setSeenCount(count);
      if (chatListEl) {
        chatListEl.scrollTop = chatListEl.scrollHeight;
      }
    }
  });

  onMount(() => {
    const unlisteners: Array<() => void> = [];
    let partyStateSeq = 0;

    const attach = async (p: Promise<() => void>) => {
      const fn = await p;
      if (disposed) fn();
      else unlisteners.push(fn);
    };

    void Promise.allSettled([
      attach(
        onPartyState((next) => {
          if (!disposed) {
            partyStateSeq += 1;
            applyPartyState(next);
          }
        }),
      ),
      attach(
        onPartyChat((msg) => {
          if (!disposed) {
            setMessages((prev) => mergeChatHistory(prev, [msg]));
          }
        }),
      ),
      attach(
        onPartyNotice((msg) => {
          if (!disposed && msg) showToast(msg);
        }),
      ),
    ]).then(() => {
      if (disposed) return;
      const seq = ++partyStateSeq;
      void partyGetState()
        .then(async (state) => {
          if (disposed || seq !== partyStateSeq) return;
          applyPartyState(state);
          if (state.active) {
            try {
              const history = await partyFetchChat();
              if (!disposed && seq === partyStateSeq && Array.isArray(history)) {
                setMessages((prev) => mergeChatHistory(prev, history));
              }
            } catch (err) {
              if (!disposed && seq === partyStateSeq) setError(normalizeError(err));
            }
          }
        })
        .catch((err) => {
          if (!disposed && seq === partyStateSeq) setError(normalizeError(err));
        })
        .finally(() => {
          if (!disposed && seq === partyStateSeq) setLoading(false);
        });
    });

    onCleanup(() => {
      disposed = true;
      for (const off of unlisteners.splice(0)) off();
    });
  });

  const normalizedJoinCode = createMemo(() => normalizePartyCode(joinCodeRaw()));
  const chatValidation = createMemo(() => validatePartyChatMessage(chatDraft()));
  const driftInfo = createMemo(() => {
    const st = party();
    if (st?.active && st.connected === false) {
      return { label: "Connecting…", state: "nudge" as const };
    }
    return formatDriftBadge(st?.drift_ms ?? 0);
  });
  const groupedChat = createMemo(() => groupChatRows(messages(), party()?.self_member_id));
  const partyMedia = createMemo(() => {
    const m = party()?.media;
    return m && m.meta_id && m.meta_id !== "home" ? m : null;
  });
  const hasMatchingSharedStream = createMemo(() => {
    const m = partyMedia();
    const s = party()?.shared_stream;
    return Boolean(m && s && s.media_key === m.media_key && /^https?:\/\//i.test(s.url));
  });
  const unreadCount = createMemo(() =>
    activeTab() === "chat" ? 0 : Math.max(0, messages().length - seenCount()),
  );

  const memberById = createMemo(() => {
    const map = new Map<string, PartyMemberDto>();
    for (const m of party()?.members ?? []) {
      map.set(m.user_id, m);
    }
    return map;
  });

  const roomCodeSlots = createMemo(() => {
    const raw =
      normalizePartyCode(party()?.code ?? "") ??
      (party()?.code ?? "").replace(/[^A-Za-z0-9]/g, "").toUpperCase();
    return Array.from({ length: 6 }, (_, i) => raw[i] ?? "—");
  });

  const activeJoinSlot = createMemo(() =>
    Math.min(5, joinCodeRaw().length),
  );

  const joinCodeSlots = createMemo(() => {
    const raw = joinCodeRaw();
    return Array.from({ length: 6 }, (_, i) => raw[i] ?? "");
  });

  const handleCreateRoom = async () => {
    setBusy(true);
    setError(null);
    try {
      const next = await partyCreate(maxMembers());
      if (disposed) return;
      setCreateDialogOpen(false);
      applyPartyState(next);
      showToast(next.code ? `Room created: ${formatPartyCode(next.code)}` : "Watch Party created");
    } catch (err) {
      if (!disposed) setError(normalizeError(err));
    } finally {
      if (!disposed) setBusy(false);
    }
  };

  const handleJoinRoom = async (e?: Event) => {
    e?.preventDefault();
    const code = normalizedJoinCode();
    if (!code) {
      setError("Enter a valid 6-character code using A–Z and 2–9 (no 0, O, 1, or I).");
      return;
    }
    setBusy(true);
    setError(null);
    try {
      const next = await partyJoin(code);
      if (disposed) return;
      applyPartyState(next);
      const history = await partyFetchChat().catch(() => [] as PartyChatMessageDto[]);
      if (!disposed && history.length) {
        setMessages((prev) => mergeChatHistory(prev, history));
      }
      showToast(`Joined ${formatPartyCode(code)}`);
    } catch (err) {
      if (!disposed) setError(normalizeError(err));
    } finally {
      if (!disposed) setBusy(false);
    }
  };

  const handleCopyCode = async () => {
    const raw = party()?.code;
    if (!raw) return;
    const message = buildPartyInviteMessage(raw, Boolean(props.isCustomServer));
    try {
      if (isTauriRuntime()) {
        await ipc.copyClipboard(message);
      } else if (typeof navigator !== "undefined" && navigator.clipboard) {
        await navigator.clipboard.writeText(message);
      }
      showToast("Invite copied");
    } catch (err) {
      setError(normalizeError(err));
    }
  };

  // Auto-join once when opened via deep link (nuvio://party/<code> or nuvioair://party/<code>).
  createEffect(() => {
    const rawInit = props.initialCode;
    if (!rawInit || loading() || busy()) return;
    const norm = normalizePartyCode(rawInit);
    if (!norm || lastAutoJoinedCode === norm) return;
    lastAutoJoinedCode = norm;
    if (party()?.active) return;
    setJoinCodeRaw(norm);
    void handleJoinRoom();
  });

  const handleToggleHostOnly = async () => {
    const cur = party();
    if (!cur?.active || !cur.is_host) return;
    setError(null);
    try {
      const next = await partySetHostOnly(!cur.host_only);
      if (!disposed) applyPartyState(next);
    } catch (err) {
      if (!disposed) setError(normalizeError(err));
    }
  };

  const handleToggleSharing = async () => {
    const cur = party();
    if (!cur?.active || !cur.is_host) return;
    setError(null);
    try {
      const next = await partySetSharing(!cur.sharing_enabled);
      if (!disposed) applyPartyState(next);
    } catch (err) {
      if (!disposed) setError(normalizeError(err));
    }
  };

  const executeConfirmedAction = async () => {
    const act = confirmAction();
    setConfirmAction(null);
    if (!act) return;
    setBusy(true);
    setError(null);
    try {
      if (act.kind === "leave") {
        const next = await partyLeave();
        if (!disposed) {
          applyPartyState(next);
          setMessages([]);
          setSeenCount(0);
          setActiveTab("party");
          showToast("Left Watch Party");
        }
      } else if (act.kind === "kick") {
        const next = await partyKickMember(act.member.user_id);
        if (!disposed) {
          applyPartyState(next);
          showToast(`Removed ${act.member.display_name}`);
        }
      }
    } catch (err) {
      if (!disposed) setError(normalizeError(err));
    } finally {
      if (!disposed) setBusy(false);
    }
  };

  const handleSendChat = async () => {
    const check = chatValidation();
    if (!check.ok || chatSending()) return;
    const optimisticClientId = `opt-${Date.now()}-${++pendingClientSeq}`;
    const optimistic: PartyChatMessageDto = {
      id: optimisticClientId,
      client_id: optimisticClientId,
      user_id: party()?.self_member_id || "me",
      display_name: "You",
      text: check.text,
      created_at_ms: Date.now(),
      pending: true,
      mine: true,
    };
    setChatSending(true);
    setError(null);
    setChatDraft("");
    setMessages((prev) => mergeChatHistory(prev, [optimistic]));
    try {
      const sent = await partySendChat(check.text);
      if (disposed) return;
      setMessages((prev) => {
        const withoutOpt = prev.filter((m) => m.client_id !== optimisticClientId);
        return mergeChatHistory(withoutOpt, [sent]);
      });
    } catch (err) {
      if (!disposed) {
        setMessages((prev) => prev.filter((m) => m.client_id !== optimisticClientId));
        setChatDraft(check.text);
        setError(normalizeError(err));
      }
    } finally {
      if (!disposed) setChatSending(false);
    }
  };

  const bufferingNames = createMemo(() => {
    const st = party();
    if (!st) return [];
    const peerIds = new Set(st.buffering_peers);
    return st.members.filter((m) => m.buffering || peerIds.has(m.user_id)).map((m) => m.display_name);
  });

  return (
    <NuvioScreen
      title="Watch party"
      onBack={props.onBack}
      onToggleFullscreen={props.onToggleFullscreen}
    >
      <div class={styles.shell}>
        <Show when={error()}>
          {(msg) => (
            <div class={styles.errorBanner} role="alert">
              {msg()}
            </div>
          )}
        </Show>

        <Show
          when={!loading()}
          fallback={
            <div class={styles.loadingWrap}>
              <LoadingArc size={28} />
            </div>
          }
        >
          <Show
            when={party()?.active}
            fallback={
              <div class={styles.idleFlow}>
                <div class={styles.seatsHero} aria-hidden="true">
                  <span class={styles.seatCircle}>N</span>
                  <span class={`${styles.seatCircle} ${styles.seatOpen} ${styles.seatSlot2}`}>
                    <IconPlus size={30} />
                  </span>
                  <span class={`${styles.seatCircle} ${styles.seatOpen} ${styles.seatSlot3}`}>
                    <IconPlus size={30} />
                  </span>
                </div>

                <h2 class={styles.heroTitle}>Join a watch party</h2>
                <p class={styles.heroCopy}>
                  Enter the 6-character code your friend shared.
                </p>

                <form class={styles.joinForm} onSubmit={(e) => void handleJoinRoom(e)}>
                  <div
                    class={styles.codeFieldWrap}
                    onClick={() => codeInputRef?.focus()}
                  >
                    <input
                      ref={codeInputRef}
                      id="wp-join-code"
                      type="text"
                      class={styles.codeInputHidden}
                      aria-label="Room code"
                      autocomplete="off"
                      spellcheck={false}
                      maxlength={7}
                      value={joinCodeRaw()}
                      onFocus={() => setCodeFocused(true)}
                      onBlur={() => setCodeFocused(false)}
                      onInput={(e) => {
                        setJoinCodeRaw(sanitizePartyCodeInput(e.currentTarget.value));
                        if (error()) setError(null);
                      }}
                    />
                    <div class={styles.joinCodeSlots} aria-hidden="true">
                      <For each={joinCodeSlots()}>
                        {(ch, idx) => {
                          const isActive = () =>
                            idx() === activeJoinSlot() && (codeFocused() || joinCodeRaw().length === 0);
                          return (
                            <span
                              class={`${styles.joinCodeSlot} ${isActive() ? styles.joinCodeSlotActive : ""} ${ch ? styles.joinCodeSlotFilled : ""}`}
                            >
                              <span class={styles.joinCodeChar}>
                                {ch ? (
                                  ch
                                ) : isActive() ? (
                                  <span class={styles.joinCodeCaret} />
                                ) : null}
                              </span>
                              <span class={styles.joinCodeLine} />
                            </span>
                          );
                        }}
                      </For>
                    </div>
                  </div>
                  <button
                    type="submit"
                    class={`${styles.partyBtn} ${styles.partyBtnPrimary} ${styles.joinSubmitBtn}`}
                    disabled={busy() || !normalizedJoinCode()}
                  >
                    {busy() ? "Joining…" : "Join"}
                  </button>
                </form>

                <p class={styles.experimentalNote}>
                  Watch parties are experimental and may not work as expected.
                </p>
                <button
                  type="button"
                  class={styles.hostHintBtn}
                  onClick={() => setCreateDialogOpen(true)}
                >
                  To host, start a party from the player.
                </button>
              </div>
            }
          >
            {/* Active room: centered 520dp Party / Chat 40px tabs (PartyScreen.kt:190-219) */}
            <div class={styles.partyTabs} role="tablist" aria-label="Watch party views">
              <span
                class={`${styles.partyTabIndicator} ${activeTab() === "chat" ? styles.partyTabIndicatorChat : ""}`}
                aria-hidden="true"
              />
              <button
                type="button"
                role="tab"
                aria-selected={activeTab() === "party"}
                class={`${styles.partyTab} ${activeTab() === "party" ? styles.partyTabSelected : ""}`}
                onClick={() => setActiveTab("party")}
              >
                Party
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={activeTab() === "chat"}
                class={`${styles.partyTab} ${activeTab() === "chat" ? styles.partyTabSelected : ""}`}
                onClick={() => {
                  setActiveTab("chat");
                  setSeenCount(messages().length);
                }}
              >
                <span>Chat</span>
                <Show when={unreadCount() > 0}>
                  <span class={styles.unreadBadge}>
                    {unreadCount() > 9 ? "9+" : unreadCount()}
                  </span>
                </Show>
              </button>
            </div>

            <Show when={activeTab() === "party"}>
              <div class={styles.partyOverview}>
                <Show when={partyMedia() || party()?.playback}>
                  <section class={styles.mediaHeader}>
                    <h2 class={styles.mediaTitle}>
                      {partyMedia()?.title ?? party()?.playback?.title}
                    </h2>
                    <span class={styles.mediaMeta}>
                      {[
                        (() => {
                          const m = partyMedia();
                          const pb = party()?.playback;
                          const s = m?.season ?? pb?.season;
                          const e = m?.episode ?? pb?.episode;
                          if (s != null && e != null) {
                            return m?.episode_title ? `S${s}E${e} · ${m.episode_title}` : `S${s}E${e}`;
                          }
                          return m?.meta_type ?? pb?.content_type ?? "";
                        })(),
                        party()?.playback ? formatPlaybackPos(party()!.playback!.position_ms) : null,
                        party()?.playback
                          ? party()!.playback!.paused
                            ? "Paused"
                            : `${party()!.playback!.rate}x`
                          : null,
                        party()?.playback ? `seq #${party()!.playback!.state_seq}` : null,
                      ]
                        .filter(Boolean)
                        .join(" · ")}
                    </span>
                  </section>
                </Show>

                {/* Exact 6-col 48dp room code grid */}
                <section class={styles.codeSection}>
                  <div class={styles.codeHeaderRow}>
                    <span class={styles.partyLabel}>Room code</span>
                    <Show when={party()?.is_host}>
                      <span class={styles.hostTag}>Host</span>
                    </Show>
                    <span
                      class={`${styles.statusText} ${
                        driftInfo().state === "synced"
                          ? styles.statusSuccess
                          : driftInfo().state === "nudge"
                            ? styles.statusWarn
                            : styles.statusDanger
                      }`}
                      title={`Clock offset: ${Math.round(party()?.clock_offset_ms ?? 0)}ms · Drift: ${Math.round(party()?.drift_ms ?? 0)}ms`}
                    >
                      <span class={styles.pulsingDot} aria-hidden="true" />
                      <span>{driftInfo().label}</span>
                    </span>
                    <button
                      type="button"
                      class={styles.iconBtn40}
                      onClick={() => void handleCopyCode()}
                      title="Copy Watch Party room code"
                      aria-label={`Copy room code ${formatPartyCode(party()?.code ?? "")}`}
                    >
                      <IconCopy size={20} />
                    </button>
                  </div>

                  <button
                    type="button"
                    class={styles.codeSlotsButton}
                    onClick={() => void handleCopyCode()}
                    aria-label={`Room code ${formatPartyCode(party()?.code ?? "")}`}
                  >
                    <span class={styles.codeSlots} aria-hidden="true">
                      <For each={roomCodeSlots()}>
                        {(ch) => (
                          <span class={styles.codeSlot}>
                            <span class={styles.codeSlotChar}>{ch}</span>
                            <span class={styles.codeSlotLine} />
                          </span>
                        )}
                      </For>
                    </span>
                  </button>

                  <div class={styles.metaCaption}>
                    <span>offset {Math.round(party()?.clock_offset_ms ?? 0)}ms</span>
                    <Show when={bufferingNames().length > 0}>
                      <span class={styles.statusWarn}>
                        · Buffering: {bufferingNames().join(", ")}
                      </span>
                    </Show>
                  </div>
                </section>

                {/* Members */}
                <section class={styles.membersSection}>
                  <div class={styles.membersHeader}>
                    <span class={styles.partyLabel}>
                      Members ({party()?.members.length ?? 0}/{party()?.max_members ?? PARTY_DEFAULT_MAX_MEMBERS})
                    </span>
                    <div class={styles.seatDots} aria-hidden="true">
                      <For
                        each={Array.from({
                          length: Math.min(8, party()?.max_members ?? PARTY_DEFAULT_MAX_MEMBERS),
                        })}
                      >
                        {(_, i) => (
                          <span
                            class={`${styles.seatDot} ${
                              i() < (party()?.members.length ?? 0) ? styles.seatDotFilled : ""
                            }`}
                          />
                        )}
                      </For>
                    </div>
                  </div>

                  <For each={party()?.members ?? []}>
                    {(member) => {
                      const avatarSrc = () => resolvePartyAvatar(member.avatar_url);
                      const isSelf = () =>
                        Boolean(party()?.self_member_id) &&
                        member.user_id === party()?.self_member_id;
                      const statusLabel = () => {
                        if (isSelf() && party()?.connected === false) return "Connecting…";
                        if (member.online) return member.buffering ? "Buffering…" : "Online";
                        return "Offline";
                      };
                      return (
                      <div class={styles.memberRow}>
                        <div class={styles.avatarWrap}>
                          <div class={styles.avatar}>
                            <Show
                              when={avatarSrc()}
                              fallback={member.display_name.slice(0, 1).toUpperCase() || "?"}
                            >
                              {(src) => (
                                <img
                                  src={src()}
                                  alt=""
                                  decoding="async"
                                  onError={() => markAvatarFailed(src())}
                                />
                              )}
                            </Show>
                          </div>
                          <span
                            class={`${styles.presence} ${
                              !member.online
                                ? styles.presenceOffline
                                : member.buffering
                                  ? styles.presenceBusy
                                  : ""
                            }`}
                            aria-hidden="true"
                          />
                        </div>
                        <div class={styles.memberCopy}>
                          <div class={styles.memberNameRow}>
                            <span class={styles.memberName}>{member.display_name}</span>
                            <Show when={member.is_host}>
                              <span class={styles.hostTag}>Host</span>
                            </Show>
                          </div>
                          <span class={styles.memberStatus}>{statusLabel()}</span>
                        </div>

                        <Show when={party()?.is_host && !member.is_host}>
                          <div class={styles.memberActions}>
                            <button
                              type="button"
                              class={styles.miniBtn}
                              disabled={true}
                              title="Host transfer is not supported by the current server protocol"
                            >
                              Make Host
                            </button>
                            <button
                              type="button"
                              class={`${styles.miniBtn} ${styles.miniBtnDanger}`}
                              onClick={() => setConfirmAction({ kind: "kick", member })}
                            >
                              Kick
                            </button>
                          </div>
                        </Show>
                      </div>
                      );
                    }}
                  </For>
                </section>

                {/* Host Controls: exact 52x32dp switch (24px on / 16px off) */}
                <Show
                  when={party()?.is_host}
                  fallback={
                    <Show when={party()?.host_only}>
                      <div class={styles.hostOnlyNote}>
                        <IconLockSmall />
                        <span>Host-only playback controls enabled</span>
                      </div>
                    </Show>
                  }
                >
                  <section class={styles.settingsSection}>
                    <button
                      type="button"
                      role="switch"
                      aria-checked={Boolean(party()?.host_only)}
                      aria-label="Host-Only Playback"
                      class={styles.switchRow}
                      onClick={() => void handleToggleHostOnly()}
                    >
                      <span class={styles.switchCopy}>
                        <span class={styles.switchTitle}>Host-Only Playback</span>
                        <span class={styles.switchDescription}>
                          Only host can pause, seek, or switch titles
                        </span>
                      </span>
                      <span class={styles.partySwitch} aria-hidden="true" />
                    </button>

                    <button
                      type="button"
                      role="switch"
                      aria-checked={Boolean(party()?.sharing_enabled)}
                      aria-label="Allow Sharing"
                      class={styles.switchRow}
                      onClick={() => void handleToggleSharing()}
                    >
                      <span class={styles.switchCopy}>
                        <span class={styles.switchTitle}>Allow Sharing</span>
                        <span class={styles.switchDescription}>
                          Let members share public non-LAN streams
                        </span>
                      </span>
                      <span class={styles.partySwitch} aria-hidden="true" />
                    </button>
                  </section>
                </Show>

                {/* Actions */}
                <div class={styles.actionsSection}>
                  <Show when={props.onOpenPartyMedia && partyMedia()}>
                    {(media) => (
                      <button
                        type="button"
                        class={`${styles.partyBtn} ${styles.partyBtnPrimary}`}
                        disabled={busy()}
                        onClick={() =>
                          props.onOpenPartyMedia?.(media(), party()?.shared_stream ?? null)
                        }
                      >
                        {hasMatchingSharedStream() ? "Play Shared Stream" : "Watch with Party"}
                      </button>
                    )}
                  </Show>
                  <button
                    type="button"
                    class={`${styles.partyBtn} ${styles.partyBtnDanger}`}
                    disabled={busy()}
                    onClick={() => setConfirmAction({ kind: "leave" })}
                  >
                    Leave Room
                  </button>
                </div>

                {/* P0-11 privacy notice */}
                <div class={styles.privacyNote} role="note">
                  <span class={styles.privacyIcon}>
                    <IconShield size={18} />
                  </span>
                  <span>
                    Private LAN media servers, local file paths, and provider credentials are never
                    shared with Watch Party members. External player handoff is disabled while a
                    room is active.
                  </span>
                </div>
              </div>
            </Show>

            {/* Chat tab: grouped 78% bubbles with incoming sender avatars */}
            <Show when={activeTab() === "chat"}>
              <section class={styles.chatSection} aria-label="Room chat">
                <div ref={chatListEl} class={styles.chatList}>
                  <Show
                    when={groupedChat().length > 0}
                    fallback={
                      <div class={styles.chatEmpty}>
                        <IconChatOutline />
                        <span class={styles.chatEmptyTitle}>No messages yet</span>
                        <span class={styles.chatEmptyMessage}>
                          Say hello to start chatting with the party.
                        </span>
                      </div>
                    }
                  >
                    <div class={styles.chatListSpacer} />
                    <For each={groupedChat()}>
                      {(row) => {
                        const sender = () => memberById().get(row.message.user_id);
                        return (
                          <div
                            class={`${styles.chatRow} ${row.mine ? styles.chatRowMine : ""} ${row.startsGroup ? styles.chatRowStartsGroup : ""} ${row.endsGroup ? styles.chatRowEndsGroup : ""}`}
                          >
                            <Show when={row.showTime}>
                              <span class={styles.chatTime}>
                                {row.message.pending
                                  ? "Sending…"
                                  : formatMessageTime(row.message.created_at_ms)}
                              </span>
                            </Show>
                            <Show when={row.startsGroup && !row.mine}>
                              <span class={styles.chatAuthor}>{row.message.display_name}</span>
                            </Show>
                            <div class={styles.chatLine}>
                              <Show when={!row.mine}>
                                <div class={styles.chatAvatarSlot}>
                                  <Show when={row.endsGroup}>
                                    <div class={styles.chatAvatar}>
                                      <Show
                                        when={resolvePartyAvatar(sender()?.avatar_url)}
                                        fallback={
                                          row.message.display_name.slice(0, 1).toUpperCase() || "?"
                                        }
                                      >
                                        {(src) => (
                                          <img
                                            src={src()}
                                            alt=""
                                            decoding="async"
                                            onError={() => markAvatarFailed(src())}
                                          />
                                        )}
                                      </Show>
                                    </div>
                                  </Show>
                                </div>
                              </Show>
                              <article
                                class={`${styles.chatBubble} ${row.message.pending ? styles.chatBubblePending : ""}`}
                              >
                                {row.message.text}
                              </article>
                            </div>
                          </div>
                        );
                      }}
                    </For>
                  </Show>
                </div>

                <div class={styles.chatComposer}>
                  <div class={styles.chatInputRow}>
                    <textarea
                      class={styles.chatInput}
                      rows={1}
                      placeholder="Write a message (Enter to send)…"
                      aria-label="Chat message"
                      value={chatDraft()}
                      onInput={(e) => setChatDraft(e.currentTarget.value)}
                      onKeyDown={(e) => {
                        if (e.key === "Enter" && !e.shiftKey) {
                          e.preventDefault();
                          void handleSendChat();
                        }
                      }}
                    />
                    <button
                      type="button"
                      class={styles.chatSendBtn}
                      aria-label="Send message"
                      disabled={chatSending() || !chatValidation().ok}
                      onClick={() => void handleSendChat()}
                    >
                      <IconArrowUp />
                    </button>
                  </div>
                  <div class={styles.chatFooter}>
                    <span>
                      {messages().length} / {PARTY_CHAT_HISTORY_CAP} messages
                    </span>
                    <span class={chatValidation().remaining < 0 ? styles.chatOver : undefined}>
                      {chatValidation().remaining} / {PARTY_CHAT_MAX_CODE_POINTS} left
                    </span>
                  </div>
                </div>
              </section>
            </Show>
          </Show>
        </Show>
      </div>

      {/* Create room modal preserving partyCreate + privacy notice without altering idle 1:1 layout */}
      <NuvioDialog
        open={createDialogOpen()}
        title="Create a room"
        onClose={() => setCreateDialogOpen(false)}
        actions={
          <>
            <button
              type="button"
              class={primitiveStyles.btnSecondary}
              onClick={() => setCreateDialogOpen(false)}
            >
              Cancel
            </button>
            <button
              type="button"
              class={primitiveStyles.btnPrimary}
              disabled={busy()}
              onClick={() => void handleCreateRoom()}
            >
              {busy() ? "Creating…" : "Create Watch Party"}
            </button>
          </>
        }
      >
        <div class={styles.createSection}>
          <div class={styles.fieldGroup}>
            <span class={styles.fieldLabel}>Maximum members ({maxMembers()})</span>
            <div class={styles.memberSelector}>
              <For each={MAX_MEMBER_OPTIONS}>
                {(count) => (
                  <NuvioChip
                    active={maxMembers() === count}
                    onClick={() => setMaxMembers(count)}
                  >
                    {count}
                  </NuvioChip>
                )}
              </For>
            </div>
          </div>
          <div class={styles.privacyNote} role="note">
            <span class={styles.privacyIcon}>
              <IconShield size={18} />
            </span>
            <span>
              Private LAN media servers, local file paths, and provider credentials are never
              shared with Watch Party members. External player handoff is disabled while a room is
              active.
            </span>
          </div>
        </div>
      </NuvioDialog>

      {/* Confirmation dialog — never window.confirm */}
      <NuvioDialog
        open={confirmAction() !== null}
        title={
          confirmAction()?.kind === "leave"
            ? "Leave Watch Party?"
            : confirmAction()?.kind === "kick"
              ? `Remove ${(confirmAction() as { kind: "kick"; member: PartyMemberDto }).member.display_name}?`
              : ""
        }
        onClose={() => setConfirmAction(null)}
        actions={
          <>
            <button
              type="button"
              class={primitiveStyles.btnSecondary}
              onClick={() => setConfirmAction(null)}
            >
              Cancel
            </button>
            <button
              type="button"
              class={primitiveStyles.btnDanger}
              onClick={() => void executeConfirmedAction()}
            >
              {confirmAction()?.kind === "leave" ? "Leave" : "Kick"}
            </button>
          </>
        }
      >
        <p class="type-body-medium" style={{ margin: 0, color: "var(--text-secondary)" }}>
          {confirmAction()?.kind === "leave"
            ? "Your playback will detach from the room. You can rejoin with the room code while it remains open."
            : "They will be disconnected from this room immediately."}
        </p>
      </NuvioDialog>
    </NuvioScreen>
  );
}
