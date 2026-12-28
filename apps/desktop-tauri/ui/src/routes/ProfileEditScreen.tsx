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
  auth: AuthStateDto;
  memberAccess: MemberAccessDto;
  onProfilesUpdated: (profiles: ProfileSummary[]) => void;
  onAvatarsLoaded?: (items: AvatarCatalogItemDto[]) => void;
  onSaved: () => void;
  onBack: () => void;
}

type PinFlowMode = "none" | "set_new" | "change_current" | "change_new" | "clear";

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

  const [avatars, setAvatars] = createSignal<AvatarCatalogItemDto[]>([]);
  const [backgrounds, setBackgrounds] = createSignal<ProfileBackgroundItemDto[]>([]);

  const [saving, setSaving] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [deleteOpen, setDeleteOpen] = createSignal(false);
  const [pinMode, setPinMode] = createSignal<PinFlowMode>("none");
  const [verifiedCurrentPin, setVerifiedCurrentPin] = createSignal<string | null>(null);
  const canResetPinWithPassword = createMemo(
    () => props.auth.status === "authenticated" && !props.auth.is_anonymous,
  );

  const fallbackColorHex = createMemo(
    () => existing()?.avatar_color_hex || PROFILE_COLORS[0],
  );

  // Hydrate fields only when switching target profile slot
  let lastHydratedKey: string | null = null;
  let pinReqSeq = 0;
  let mounted = true;
  onCleanup(() => {
    mounted = false;
    pinReqSeq += 1;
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
    setVerifiedCurrentPin(null);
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

  onMount(() => {
    if (!isTauriRuntime()) {
      if (import.meta.env.DEV) {
        const mockAvatars = createDevMockAvatars();
        setAvatars(mockAvatars);
        props.onAvatarsLoaded?.(mockAvatars);
      }
      return;
    }
    void Promise.allSettled([
      ipc.profileListAvatars(),
      ipc.profileListBackgrounds(),
    ]).then(([avRes, bgRes]) => {
      if (avRes.status === "fulfilled") {
        setAvatars(avRes.value);
        props.onAvatarsLoaded?.(avRes.value);
        if (isNew() && !avatarUrl().trim() && !selectedAvatarId() && avRes.value.length > 0) {
          setSelectedAvatarId(avRes.value[0].id);
        }
      }
      if (bgRes.status === "fulfilled") setBackgrounds(bgRes.value);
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
    if (!item) return null;
    return resolveMediaAssetUrl(item.image_url, (p) => protocolUrl("nuvio-asset", p));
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
      props.onBack();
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
          title={isNew() ? "Add Profile" : "Edit Profile"}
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
                  previewAvatarSrc() ? styles.previewAvatarImage : ""
                }`}
                style={{ "--preview-color": previewAccent() }}
              >
                <Show
                  when={previewAvatarSrc()}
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
                    <img src={src()} alt={name() || "Profile"} class={styles.previewImg} />
                  )}
                </Show>
              </div>

              <div class={styles.identityMeta}>
                <span class={`type-title-large ${styles.identityTitle}`}>
                  {name().trim() || (isNew() ? "New profile" : "Unnamed profile")}
                </span>
                <span class={styles.identitySubtitle}>
                  {[
                    isNew() ? "New profile" : `Profile ${existing()!.profile_index}`,
                    usesPrimaryAddons() ? "Primary addons on" : "Primary addons off",
                  ].join("  |  ")}
                </span>
                <span class={styles.identitySubtitle}>
                  {validCustomAvatarUrl()
                    ? "Custom avatar URL selected."
                    : selectedAvatarItem()
                      ? `Avatar: ${selectedAvatarItem()!.display_name}`
                      : avatars().length > 0
                        ? "Choose an avatar below."
                        : "Avatar options pending"}
                </span>
              </div>
            </div>

            <input
              type="text"
              class={styles.nuvioInput}
              data-focus-id="profile-edit-name"
              placeholder="Profile name"
              maxLength={32}
              value={name()}
              onInput={(e) => {
                setName(e.currentTarget.value);
                setError(null);
              }}
            />

            <div class={styles.optionRow}>
              <div class={styles.optionText}>
                <span class={styles.optionTitle}>Use Primary Addons</span>
                <span class={styles.optionDesc}>
                  Share the main profile&apos;s addon setup instead of managing a separate list.
                </span>
              </div>
              <Switch
                checked={usesPrimaryAddons()}
                ariaLabel="Use primary addons"
                focusId="profile-edit-primary-addons"
                onChange={setUsesPrimaryAddons}
              />
            </div>
          </div>
        </NuvioSurfaceCard>

        {/* Custom Avatar URL Card (ProfileEditScreen.kt:150-185) */}
        <NuvioSurfaceCard>
          <div class={styles.cardColumnTight}>
            <h2 class={`type-title-large ${styles.cardHeading}`}>Custom avatar URL</h2>
            <p class={styles.cardDescTight}>
              Paste an image link, or leave this empty to use the built-in avatar catalog.
            </p>
            <input
              type="url"
              class={styles.nuvioInput}
              data-focus-id="profile-edit-avatar-url"
              placeholder="https://example.com/avatar.png"
              value={avatarUrl()}
              onInput={(e) => {
                const val = e.currentTarget.value;
                setAvatarUrl(val);
                if (val.trim()) setSelectedAvatarId(null);
              }}
            />
            <Show when={avatarUrlInvalid()}>
              <p class={styles.errorText}>
                Enter a valid http:// or https:// image URL.
              </p>
            </Show>
          </div>
        </NuvioSurfaceCard>

        {/* ProfileBackgroundPicker Card (ProfileEditScreen.kt:187-218, ProfileBackgroundPicker.kt) */}
        <Show when={canChooseBackground()}>
          <NuvioSurfaceCard>
            <div class={styles.cardColumn}>
              <h2 class="type-title-large">Choose background</h2>
              <p class={styles.cardDesc}>
                Member perk: customize the background shown on your profile.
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
                    Normal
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
                          Custom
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
            <h2 class={`type-title-large ${styles.cardHeading}`}>Choose an avatar</h2>
            <p class={styles.cardDesc}>
              {selectedAvatarItem()?.display_name ??
                (avatars().length === 0 ? "Loading avatars…" : "Select an avatar for this profile.")}
            </p>
            <Show when={avatars().length > 0}>
              <div class={styles.avatarGrid}>
                <For each={avatars()}>
                  {(item) => {
                    const selected = () =>
                      !validCustomAvatarUrl() && selectedAvatarId() === item.id;
                    const src = () =>
                      resolveMediaAssetUrl(item.image_url, (p) =>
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
                        <Show when={src()}>
                          {(u) => (
                            <img src={u()} alt={item.display_name} class={styles.previewImg} />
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
                <h2 class="type-title-large">Security</h2>
                <p class={styles.cardDesc}>
                  {p().pin_enabled
                    ? "This profile is protected by a PIN lock."
                    : "Protect this profile with a 4-digit PIN lock."}
                </p>
                <Show
                  when={p().pin_enabled}
                  fallback={
                    <NuvioPrimaryButton
                      focusId="profile-pin-set"
                      onClick={() => setPinMode("set_new")}
                    >
                      Set PIN lock
                    </NuvioPrimaryButton>
                  }
                >
                  <div class={styles.footerActions}>
                    <NuvioPrimaryButton
                      focusId="profile-pin-change"
                      onClick={() => {
                        setVerifiedCurrentPin(null);
                        setPinMode("change_current");
                      }}
                    >
                      Change PIN
                    </NuvioPrimaryButton>
                    <button
                      type="button"
                      class={primitiveStyles.btnSecondary}
                      data-focus-id="profile-pin-clear"
                      onClick={() => setPinMode("clear")}
                    >
                      Remove PIN lock
                    </button>
                  </div>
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
            {saving() ? "Saving…" : isNew() ? "Create Profile" : "Save Changes"}
          </NuvioPrimaryButton>

          <Show when={!isNew() && (existing()?.profile_index ?? 0) > 1}>
            <button
              type="button"
              class={styles.deleteBtn}
              data-focus-id="profile-edit-delete"
              disabled={saving()}
              onClick={() => setDeleteOpen(true)}
            >
              Delete Profile
            </button>
          </Show>
        </div>
      </form>

      <DialogSurface
        open={deleteOpen()}
        title="Delete Profile"
        onClose={() => setDeleteOpen(false)}
        actions={
          <>
            <button
              type="button"
              class={primitiveStyles.btnSecondary}
              onClick={() => setDeleteOpen(false)}
            >
              Cancel
            </button>
            <button
              type="button"
              class={primitiveStyles.btnDanger}
              onClick={() => void handleDelete()}
            >
              Delete
            </button>
          </>
        }
      >
        <p class={styles.cardDesc}>
          Permanently delete {existing()?.name ?? ""}?
        </p>
      </DialogSurface>

      <PinEntryModal
        open={pinMode() === "set_new"}
        title="Enter new PIN"
        profileName={existing()?.name ?? ""}
        onVerify={(pin) => runPinRequest((profileIndex) => ipc.profileSetPin(profileIndex, pin, null))}
        onVerified={() => {
          setPinMode("none");
          void refreshProfilesList();
        }}
        onClose={() => setPinMode("none")}
      />

      <PinEntryModal
        open={pinMode() === "change_current"}
        title="Enter current PIN"
        profileName={existing()?.name ?? ""}
        onVerify={(pin) => runPinRequest((profileIndex) => ipc.profileVerifyPin(profileIndex, pin))}
        onVerified={(pin) => {
          setVerifiedCurrentPin(pin);
          setPinMode("change_new");
        }}
        onClose={() => {
          setVerifiedCurrentPin(null);
          setPinMode("none");
        }}
      />

      <PinEntryModal
        open={pinMode() === "change_new"}
        title="Enter new PIN"
        profileName={existing()?.name ?? ""}
        onVerify={(pin) =>
          runPinRequest((profileIndex) =>
            ipc.profileSetPin(profileIndex, pin, verifiedCurrentPin()),
          )
        }
        onVerified={() => {
          setVerifiedCurrentPin(null);
          setPinMode("none");
          void refreshProfilesList();
        }}
        onClose={() => {
          setVerifiedCurrentPin(null);
          setPinMode("none");
        }}
      />

      <PinEntryModal
        open={pinMode() === "clear"}
        title="Remove PIN lock"
        profileName={existing()?.name ?? ""}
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
