import { createEffect, createMemo, createSignal, For, onCleanup, onMount, Show } from "solid-js";
import {
  DialogSurface,
  NuvioPrimaryButton,
  NuvioScreenHeader,
  NuvioSurfaceCard,
  primitiveStyles,
  showToast,
  Switch,
} from "../components/Primitives";
import { t } from "../core/i18n";
import { IconCheck, IconUser } from "../core/icons";
import { ipc, isTauriRuntime, normalizeError, protocolUrl } from "../core/ipc";
import {
  createDevMockAvatars,
  hasEntitlement,
  isValidAvatarUrl,
  normalizedAvatarUrl,
  PROFILE_COLORS,
  resolveMediaAssetUrl,
} from "../core/phase2Helpers";
import type {
  AuthStateDto,
  AvatarCatalogItemDto,
  MemberAccessDto,
  ProfileBackgroundItemDto,
  ProfileSummary,
} from "../core/types";
import { PinEntryModal } from "./ProfileSelectionScreen";
import styles from "./ProfileEditScreen.module.css";

interface ProfileEditScreenProps {
  profileIndex?: number;
  profiles: readonly ProfileSummary[];
  avatars?: readonly AvatarCatalogItemDto[];
  auth: AuthStateDto;
  memberAccess: MemberAccessDto;
  onProfilesUpdated: (profiles: ProfileSummary[]) => void;
  onAvatarsLoaded?: (items: AvatarCatalogItemDto[]) => void;
  onSaved: () => void;
  onDeleted?: (deletedProfileIndex: number) => void;
  onBack: () => void;
}

type PinFlowMode = "none" | "set_new" | "clear";
type AvatarsStatus = "loading" | "loaded" | "error";

export function ProfileEditScreen(props: ProfileEditScreenProps) {
  const existing = createMemo(() =>
    props.profileIndex !== undefined
      ? props.profiles.find((p) => p.profile_index === props.profileIndex) ?? null
      : null,
  );
  const isNew = createMemo(() => existing() === null);

  const [name, setName] = createSignal("");
  const [selectedAvatarId, setSelectedAvatarId] = createSignal<string | null>(null);
  const [avatarUrl, setAvatarUrl] = createSignal("");
  const [selectedBgId, setSelectedBgId] = createSignal<string | null>(null);
  const [selectedBgUrl, setSelectedBgUrl] = createSignal<string | null>(null);
  const [usesPrimaryAddons, setUsesPrimaryAddons] = createSignal(false);

  const [avatars, setAvatars] = createSignal<AvatarCatalogItemDto[]>(
    props.avatars ? [...props.avatars] : [],
  );
  const [avatarsStatus, setAvatarsStatus] = createSignal<AvatarsStatus>(
    props.avatars && props.avatars.length > 0 ? "loaded" : "loading",
  );
  const [avatarsError, setAvatarsError] = createSignal<string | null>(null);
  const [backgrounds, setBackgrounds] = createSignal<ProfileBackgroundItemDto[]>([]);
  const [failedAvatarIds, setFailedAvatarIds] = createSignal<Record<string, true>>({});
  const [previewImgFailed, setPreviewImgFailed] = createSignal(false);

  const [saving, setSaving] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [deleteOpen, setDeleteOpen] = createSignal(false);
  const [pinMode, setPinMode] = createSignal<PinFlowMode>("none");
  const canResetPinWithPassword = createMemo(
    () => props.auth.status === "authenticated" && !props.auth.is_anonymous,
  );

  const fallbackColorHex = createMemo(
    () => existing()?.avatar_color_hex || PROFILE_COLORS[0],
  );

  // Hydrate fields only when switching target profile slot
  let lastHydratedKey: string | null = null;
  let pinReqSeq = 0;
  let avatarLoadSeq = 0;
  let localAvatarsSettled = false;
  let bgLoadSeq = 0;
  let mounted = true;
  onCleanup(() => {
    mounted = false;
    pinReqSeq += 1;
    avatarLoadSeq += 1;
    bgLoadSeq += 1;
  });

  const unavailablePinResult = (message = "Profile unavailable") => ({
    unlocked: false,
    retry_after_seconds: 0,
    message,
    verified_offline: false,
  });

  const runPinRequest = async (
    op: (profileIndex: number) => Promise<Awaited<ReturnType<typeof ipc.profileVerifyPin>>>,
  ) => {
    const cur = existing();
    if (!cur) return unavailablePinResult();
    const targetIndex = cur.profile_index;
    const seq = ++pinReqSeq;
    const res = await op(targetIndex);
    if (!mounted || seq !== pinReqSeq || existing()?.profile_index !== targetIndex) {
      return unavailablePinResult("");
    }
    return res;
  };

  createEffect(() => {
    const p = existing();
    const key = p ? `${p.profile_index}:${p.id}` : "__new__";
    if (key === lastHydratedKey) return;
    lastHydratedKey = key;
    pinReqSeq += 1;
    setPinMode("none");
    if (!p) {
      setName("");
      setSelectedAvatarId(null);
      setAvatarUrl("");
      setSelectedBgId(null);
      setSelectedBgUrl(null);
      setUsesPrimaryAddons(false);
      return;
    }
    setName(p.name);
    setSelectedAvatarId(p.avatar_id);
    setAvatarUrl(p.avatar_url ?? "");
    setSelectedBgId(p.profile_background_id);
    setSelectedBgUrl(p.profile_background_url);
    setUsesPrimaryAddons(p.uses_primary_addons);
  });

  const canChooseBackground = createMemo(
    () => !isNew() && hasEntitlement(props.memberAccess, "PROFILE_BACKGROUNDS"),
  );

  // Keep preloaded parent catalog reflected before local fetch settles (never resurrect stale items after []).
  createEffect(() => {
    const incoming = props.avatars;
    if (!localAvatarsSettled && incoming && incoming.length > 0 && avatars().length === 0) {
      setAvatars([...incoming]);
      setAvatarsStatus("loaded");
      setAvatarsError(null);
    }
  });

  // Reactive default avatar selection for NEW profiles only (ProfileEditScreen.kt:104-108).
  createEffect(() => {
    if (isNew() && !avatarUrl().trim() && !selectedAvatarId() && avatars().length > 0) {
      setSelectedAvatarId(avatars()[0].id);
    }
  });

  const loadAvatars = (clearFailures = false) => {
    if (clearFailures) setFailedAvatarIds({});
    if (!isTauriRuntime()) {
      localAvatarsSettled = true;
      if (import.meta.env.DEV) {
        const mockAvatars = createDevMockAvatars();
        setAvatars(mockAvatars);
        setAvatarsStatus("loaded");
        setAvatarsError(null);
        props.onAvatarsLoaded?.(mockAvatars);
      } else {
        setAvatarsStatus("error");
        setAvatarsError("Avatar catalog requires the desktop runtime.");
      }
      return;
    }
    const seq = ++avatarLoadSeq;
    setAvatarsStatus(avatars().length > 0 ? "loaded" : "loading");
    setAvatarsError(null);
    void ipc
      .profileListAvatars()
      .then((list) => {
        if (!mounted || seq !== avatarLoadSeq) return;
        localAvatarsSettled = true;
        setFailedAvatarIds((prev) => {
          const prevUrls = new Map(avatars().map((a) => [a.id, a.image_url]));
          const next: Record<string, true> = {};
          for (const item of list) {
            if (prev[item.id] && prevUrls.get(item.id) === item.image_url) {
              next[item.id] = true;
            }
          }
          return next;
        });
        setAvatars(list);
        setAvatarsStatus("loaded");
        setAvatarsError(null);
        props.onAvatarsLoaded?.(list);
      })
      .catch((err) => {
        if (!mounted || seq !== avatarLoadSeq) return;
        localAvatarsSettled = true;
        if (avatars().length > 0) {
          setAvatarsStatus("loaded");
        } else {
          setAvatarsStatus("error");
          setAvatarsError(normalizeError(err));
        }
      });
  };

  onMount(() => {
    loadAvatars();
  });

  // Reactive background preload when entitlement flips true after mount.
  createEffect(() => {
    if (!canChooseBackground() || !isTauriRuntime()) return;
    const seq = ++bgLoadSeq;
    void ipc
      .profileListBackgrounds()
      .then((items) => {
        if (!mounted || seq !== bgLoadSeq) return;
        setBackgrounds(items);
      })
      .catch(() => {
        // Non-fatal: keep Normal / Custom background options usable.
      });
  });

  const validCustomAvatarUrl = createMemo(() => normalizedAvatarUrl(avatarUrl()));
  const avatarUrlInvalid = createMemo(
    () => avatarUrl().trim().length > 0 && !isValidAvatarUrl(avatarUrl()),
  );

  const selectedAvatarItem = createMemo(() =>
    !validCustomAvatarUrl() && selectedAvatarId()
      ? avatars().find((a) => a.id === selectedAvatarId()) ?? null
      : null,
  );

  const previewAccent = createMemo(
    () => selectedAvatarItem()?.bg_color || fallbackColorHex(),
  );

  const previewAvatarSrc = createMemo(() => {
    const custom = validCustomAvatarUrl();
    if (custom) {
      return resolveMediaAssetUrl(custom, (p) => protocolUrl("nuvio-asset", p));
    }
    const item = selectedAvatarItem();
    if (!item || failedAvatarIds()[item.id]) return null;
    return resolveMediaAssetUrl(item.image_url, (p) => protocolUrl("nuvio-asset", p));
  });

  createEffect(() => {
    previewAvatarSrc();
    setPreviewImgFailed(false);
  });

  const visiblePreviewSrc = createMemo(() => {
    const src = previewAvatarSrc();
    return src && !previewImgFailed() ? src : null;
  });

  const customBackgroundUrl = createMemo(() => {
    const raw = existing()?.profile_background_url?.trim();
    return raw ? raw : null;
  });

  const handleSave = async (e: Event) => {
    e.preventDefault();
    const trimmed = name().trim();
    if (!trimmed || avatarUrlInvalid() || saving()) return;
    if (!isTauriRuntime()) {
      showToast("Profile save requires the desktop runtime.");
      return;
    }
    setError(null);
    setSaving(true);
    try {
      const nextColor = selectedAvatarItem()?.bg_color || fallbackColorHex();
      const nextAvatarUrl = validCustomAvatarUrl();
      const nextAvatarId = nextAvatarUrl ? null : selectedAvatarId();
      if (isNew()) {
        await ipc.profileCreate({
          name: trimmed,
          avatar_color_hex: nextColor,
          avatar_id: nextAvatarId,
          avatar_url: nextAvatarUrl,
          uses_primary_addons: usesPrimaryAddons(),
        });
      } else {
        await ipc.profileUpdate({
          profile_index: existing()!.profile_index,
          name: trimmed,
          avatar_color_hex: nextColor,
          avatar_id: nextAvatarId,
          avatar_url: nextAvatarUrl,
          profile_background_id: selectedBgId(),
          profile_background_url: selectedBgUrl(),
          uses_primary_addons: usesPrimaryAddons(),
        });
      }
      const updated = await ipc.profileList();
      props.onProfilesUpdated(updated);
      props.onSaved();
    } catch (err) {
      setError(normalizeError(err));
    } finally {
      setSaving(false);
    }
  };

  const handleDelete = async () => {
    const p = existing();
    if (!p || p.profile_index <= 1) return;
    setDeleteOpen(false);
    try {
      const remaining = await ipc.profileDelete(p.profile_index);
      props.onProfilesUpdated(remaining);
      if (props.onDeleted) {
        props.onDeleted(p.profile_index);
      } else {
        props.onBack();
      }
    } catch (err) {
      setError(normalizeError(err));
    }
  };

  const refreshProfilesList = async () => {
    try {
      props.onProfilesUpdated(await ipc.profileList());
    } catch {
      // Ignore refresh failure after mutation.
    }
  };

  return (
    <div class={styles.page} data-focus-group="profile-edit">
      <div class={styles.stickyHeader}>
        <NuvioScreenHeader
          title={isNew() ? t("profile_edit_add_title") : t("profile_edit_edit_title")}
          onBack={props.onBack}
          onToggleFullscreen={() => {
            void ipc.toggleFullscreen().catch((err) => {
              console.warn("toggleFullscreen failed:", err);
            });
          }}
        />
      </div>

      <form class={styles.content} onSubmit={(e) => void handleSave(e)}>
        {/* Identity Card (ProfileEditScreen.kt:444-565) */}
        <NuvioSurfaceCard>
          <div class={styles.identityCardCol}>
            <div class={styles.identityRow}>
              <div
                class={`${styles.previewAvatar} ${
                  visiblePreviewSrc() ? styles.previewAvatarImage : ""
                }`}
                style={{ "--preview-color": previewAccent() }}
              >
                <Show
                  when={visiblePreviewSrc()}
                  fallback={
                    name().trim() ? (
                      <span class="type-display-large">
                        {name().trim().slice(0, 1).toUpperCase()}
                      </span>
                    ) : (
                      <IconUser class={styles.previewFallbackIcon} />
                    )
                  }
                >
                  {(src) => (
                    <img
                      src={src()}
                      alt={name() || "Profile"}
                      class={styles.previewImg}
                      onError={() => setPreviewImgFailed(true)}
                    />
                  )}
                </Show>
              </div>

              <div class={styles.identityMeta}>
                <span class={`type-title-large ${styles.identityTitle}`}>
                  {name().trim() || (isNew() ? t("profile_new") : t("profile_unnamed"))}
                </span>
                <span class={styles.identitySubtitle}>
                  {[
                    isNew() ? t("profile_new") : t("profile_label_number", existing()!.profile_index),
                    usesPrimaryAddons() ? t("profile_primary_addons_on") : t("profile_primary_addons_off"),
                  ].join("  |  ")}
                </span>
                <span class={styles.identitySubtitle}>
                  {validCustomAvatarUrl()
                    ? t("profile_custom_avatar_selected")
                    : selectedAvatarItem()
                      ? t("profile_avatar_selected", selectedAvatarItem()!.display_name)
                      : avatars().length > 0
                        ? t("profile_choose_avatar_below")
                        : avatarsStatus() === "error"
                          ? "Avatar catalog unavailable. You can still use initials or a custom URL."
                          : t("profile_avatar_options_pending")}
                </span>
              </div>
            </div>

            <input
              type="text"
              class={styles.nuvioInput}
              data-focus-id="profile-edit-name"
              placeholder={t("profile_name_placeholder")}
              maxLength={40}
              value={name()}
              onInput={(e) => {
                setName(e.currentTarget.value);
                setError(null);
              }}
            />

            <div class={styles.optionRow}>
              <div class={styles.optionText}>
                <span class={styles.optionTitle}>{t("profile_use_primary_addons")}</span>
                <span class={styles.optionDesc}>
                  {t("profile_use_primary_addons_description")}
                </span>
              </div>
              <Switch
                checked={usesPrimaryAddons()}
                ariaLabel={t("profile_use_primary_addons")}
                focusId="profile-edit-primary-addons"
                onChange={setUsesPrimaryAddons}
              />
            </div>
          </div>
        </NuvioSurfaceCard>

        {/* Custom Avatar URL Card (ProfileEditScreen.kt:150-185) */}
        <NuvioSurfaceCard>
          <div class={styles.cardColumnTight}>
            <h2 class={`type-title-large ${styles.cardHeading}`}>{t("profile_custom_avatar_url")}</h2>
            <p class={styles.cardDescTight}>
              {t("profile_custom_avatar_url_description")}
            </p>
            <input
              type="url"
              class={styles.nuvioInput}
              data-focus-id="profile-edit-avatar-url"
              placeholder={t("profile_custom_avatar_url_placeholder")}
              value={avatarUrl()}
              onInput={(e) => {
                const val = e.currentTarget.value;
                setAvatarUrl(val);
                if (val.trim()) setSelectedAvatarId(null);
              }}
            />
            <Show when={avatarUrlInvalid()}>
              <p class={styles.errorText}>
                {t("profile_avatar_url_invalid")}
              </p>
            </Show>
          </div>
        </NuvioSurfaceCard>

        {/* ProfileBackgroundPicker Card (ProfileEditScreen.kt:187-218, ProfileBackgroundPicker.kt) */}
        <Show when={canChooseBackground()}>
          <NuvioSurfaceCard>
            <div class={styles.cardColumn}>
              <h2 class="type-title-large">{t("profile_choose_background")}</h2>
              <p class={styles.cardDesc}>
                {t("profile_background_member_note")}
              </p>

              <div class={styles.bgFlow}>
                <button
                  type="button"
                  class={styles.bgItem}
                  data-focus-id="profile-bg-normal"
                  onClick={() => {
                    setSelectedBgId(null);
                    setSelectedBgUrl(null);
                  }}
                >
                  <div
                    class={`${styles.bgPreview} ${
                      !selectedBgId() && !selectedBgUrl() ? styles.bgPreviewSelected : ""
                    }`}
                    style={{ "--preview-color": previewAccent() }}
                  >
                    <div class={styles.bgNormalFill} />
                    <Show when={!selectedBgId() && !selectedBgUrl()}>
                      <span class={styles.bgCheck}>
                        <IconCheck class={styles.bgCheckIcon} />
                      </span>
                    </Show>
                  </div>
                  <span
                    class={`${styles.bgLabel} ${
                      !selectedBgId() && !selectedBgUrl() ? styles.bgLabelSelected : ""
                    }`}
                  >
                    {t("profile_background_normal")}
                  </span>
                </button>

                {/* Custom background URL tile (ProfileBackgroundPicker.kt:83-102) */}
                <Show when={customBackgroundUrl()}>
                  {(imgUrl) => {
                    const selected = () =>
                      !selectedBgId() && selectedBgUrl() === imgUrl();
                    return (
                      <button
                        type="button"
                        class={styles.bgItem}
                        data-focus-id="profile-bg-custom"
                        onClick={() => {
                          setSelectedBgId(null);
                          setSelectedBgUrl(imgUrl());
                        }}
                      >
                        <div
                          class={`${styles.bgPreview} ${
                            selected() ? styles.bgPreviewSelected : ""
                          }`}
                        >
                          <img
                            src={
                              resolveMediaAssetUrl(imgUrl(), (p) =>
                                protocolUrl("nuvio-asset", p),
                              ) ?? imgUrl()
                            }
                            alt=""
                            class={styles.previewImg}
                          />
                          <Show when={selected()}>
                            <span class={styles.bgCheck}>
                              <IconCheck class={styles.bgCheckIcon} />
                            </span>
                          </Show>
                        </div>
                        <span
                          class={`${styles.bgLabel} ${
                            selected() ? styles.bgLabelSelected : ""
                          }`}
                        >
                          {t("profile_background_custom")}
                        </span>
                      </button>
                    );
                  }}
                </Show>

                <For each={backgrounds()}>
                  {(bg) => {
                    const selected = () =>
                      !selectedBgUrl() && selectedBgId() === bg.id;
                    const src = () => protocolUrl("nuvio-asset", bg.asset_path);
                    return (
                      <button
                        type="button"
                        class={styles.bgItem}
                        data-focus-id={`profile-bg-${bg.id}`}
                        onClick={() => {
                          setSelectedBgId(bg.id);
                          setSelectedBgUrl(null);
                        }}
                      >
                        <div
                          class={`${styles.bgPreview} ${
                            selected() ? styles.bgPreviewSelected : ""
                          }`}
                        >
                          <img
                            src={src()}
                            alt={bg.display_name}
                            class={styles.previewImg}
                          />
                          <Show when={selected()}>
                            <span class={styles.bgCheck}>
                              <IconCheck class={styles.bgCheckIcon} />
                            </span>
                          </Show>
                        </div>
                        <span
                          class={`${styles.bgLabel} ${
                            selected() ? styles.bgLabelSelected : ""
                          }`}
                        >
                          {bg.display_name}
                        </span>
                      </button>
                    );
                  }}
                </For>
              </div>
            </div>
          </NuvioSurfaceCard>
        </Show>

        {/* AvatarPicker Card (ProfileEditScreen.kt:220-250, AvatarPicker.kt — no category tabs, no lock overlay) */}
        <NuvioSurfaceCard>
          <div class={styles.cardColumn}>
            <h2 class={`type-title-large ${styles.cardHeading}`}>{t("profile_choose_avatar")}</h2>
            <p class={styles.cardDesc}>
              {selectedAvatarItem()?.display_name ??
                (avatars().length > 0
                  ? t("profile_select_avatar")
                  : avatarsStatus() === "loading"
                    ? t("profile_loading_avatars")
                    : avatarsError() || t("profile_avatar_options_pending"))}
            </p>
            <Show when={avatars().length === 0 && avatarsStatus() !== "loading"}>
              <div>
                <button
                  type="button"
                  class={primitiveStyles.btnSecondary}
                  data-focus-id="profile-avatars-retry"
                  onClick={() => loadAvatars(true)}
                >
                  Retry
                </button>
              </div>
            </Show>
            <Show when={avatars().length > 0}>
              <div class={styles.avatarGrid}>
                <For each={avatars()}>
                  {(item) => {
                    const selected = () =>
                      !validCustomAvatarUrl() && selectedAvatarId() === item.id;
                    const src = () =>
                      failedAvatarIds()[item.id]
                        ? null
                        : resolveMediaAssetUrl(item.image_url, (p) =>
                            protocolUrl("nuvio-asset", p),
                          );
                    return (
                      <button
                        type="button"
                        data-focus-id={`avatar-${item.id}`}
                        aria-label={item.display_name}
                        aria-pressed={selected()}
                        class={`${styles.avatarItem} ${
                          selected() ? styles.avatarItemSelected : ""
                        }`}
                        style={{ "--avatar-bg": item.bg_color ?? "var(--surface-card)" }}
                        onClick={() => {
                          setAvatarUrl("");
                          setSelectedAvatarId(item.id);
                        }}
                      >
                        <Show
                          when={src()}
                          fallback={
                            <span class={styles.avatarInitial}>
                              {item.display_name.slice(0, 1).toUpperCase()}
                            </span>
                          }
                        >
                          {(u) => (
                            <img
                              src={u()}
                              alt={item.display_name}
                              class={styles.previewImg}
                              onError={() =>
                                setFailedAvatarIds((prev) =>
                                  prev[item.id] ? prev : { ...prev, [item.id]: true },
                                )
                              }
                            />
                          )}
                        </Show>
                      </button>
                    );
                  }}
                </For>
              </div>
            </Show>
          </div>
        </NuvioSurfaceCard>

        {/* Security Card (ProfileEditScreen.kt:252-286 — single Set/Remove PIN button) */}
        <Show when={!isNew() && existing()}>
          {(p) => (
            <NuvioSurfaceCard>
              <div class={styles.cardColumn}>
                <h2 class="type-title-large">{t("profile_security")}</h2>
                <p class={styles.cardDesc}>
                  {p().pin_enabled
                    ? t("profile_security_pin_enabled")
                    : t("profile_security_pin_disabled")}
                </p>
                <Show
                  when={p().pin_enabled}
                  fallback={
                    <NuvioPrimaryButton
                      focusId="profile-pin-set"
                      onClick={() => setPinMode("set_new")}
                    >
                      {t("profile_set_pin_lock")}
                    </NuvioPrimaryButton>
                  }
                >
                  <NuvioPrimaryButton
                    focusId="profile-pin-clear"
                    onClick={() => setPinMode("clear")}
                  >
                    {t("profile_remove_pin_lock")}
                  </NuvioPrimaryButton>
                </Show>
              </div>
            </NuvioSurfaceCard>
          )}
        </Show>

        <div class={styles.footerActions}>
          <Show when={error()}>
            {(msg) => (
              <p class={styles.errorText} role="alert">
                {msg()}
              </p>
            )}
          </Show>

          <NuvioPrimaryButton
            type="submit"
            focusId="profile-edit-save"
            disabled={!name().trim() || avatarUrlInvalid() || saving()}
          >
            {saving()
              ? t("profile_saving")
              : isNew()
                ? t("profile_create_profile")
                : t("profile_save_changes")}
          </NuvioPrimaryButton>

          <Show when={!isNew() && (existing()?.profile_index ?? 0) > 1}>
            <button
              type="button"
              class={styles.deleteBtn}
              data-focus-id="profile-edit-delete"
              disabled={saving()}
              onClick={() => setDeleteOpen(true)}
            >
              {t("profile_delete_title")}
            </button>
          </Show>
        </div>
      </form>

      <DialogSurface
        open={deleteOpen()}
        title={t("profile_delete_title")}
        onClose={() => setDeleteOpen(false)}
        actions={
          <>
            <button
              type="button"
              class={primitiveStyles.btnSecondary}
              onClick={() => setDeleteOpen(false)}
            >
              {t("action_cancel")}
            </button>
            <button
              type="button"
              class={primitiveStyles.btnDanger}
              onClick={() => void handleDelete()}
            >
              {t("action_delete")}
            </button>
          </>
        }
      >
        <p class={styles.cardDesc}>
          {t("profile_delete_confirm_message", existing()?.name ?? "")}
        </p>
      </DialogSurface>

      <PinEntryModal
        open={pinMode() === "set_new"}
        title={t("profile_set_pin_lock")}
        profileName={existing()?.name ?? ""}
        onVerify={(pin) => runPinRequest((profileIndex) => ipc.profileSetPin(profileIndex, pin, null))}
        onVerified={() => {
          setPinMode("none");
          void refreshProfilesList();
        }}
        onClose={() => setPinMode("none")}
      />

      <PinEntryModal
        open={pinMode() === "clear"}
        title={t("profile_enter_pin")}
        profileName={t("profile_remove_pin_for", existing()?.name ?? "")}
        allowPasswordReset={canResetPinWithPassword()}
        onVerify={(pin) => runPinRequest((profileIndex) => ipc.profileClearPin(profileIndex, pin))}
        onResetWithPassword={(pw) =>
          runPinRequest((profileIndex) => ipc.profileClearPinWithPassword(profileIndex, pw))
        }
        onVerified={() => {
          setPinMode("none");
          void refreshProfilesList();
        }}
        onClose={() => setPinMode("none")}
      />
    </div>
  );
}
