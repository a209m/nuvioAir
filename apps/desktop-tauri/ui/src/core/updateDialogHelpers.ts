export type UpdateDialogPhase = "ready" | "installing" | "restarting";

export interface UpdateDialogInfo {
  current_version: string;
  latest_version: string | null;
  release_notes: string | null;
  download_url: string | null;
  verified_signature: boolean;
}

export interface UpdateDialogViewModel {
  phase: UpdateDialogPhase;
  busy: boolean;
  title: string;
  subtitle: string;
  currentVersionLabel: string;
  latestVersionLabel: string;
  trustLabel: string;
  trustVerified: boolean;
  primaryLabel: string;
  secondaryLabel: string;
  progressStatus: string | null;
  helperNote: string | null;
  releaseNotes: string | null;
  safeDownloadUrl: string | null;
}

export interface UpdateDialogInput {
  info: UpdateDialogInfo;
  installing: boolean;
  restarting: boolean;
  statusMessage?: string | null;
  error: string | null;
}

export function formatVersionTag(raw: string | null | undefined): string {
  const trimmed = raw?.trim() ?? "";
  if (!trimmed) return "";
  if (/^v/i.test(trimmed)) {
    return `v${trimmed.slice(1)}`;
  }
  return `v${trimmed}`;
}

export function safeHttpsUrl(raw: string | null | undefined): string | null {
  const trimmed = raw?.trim() ?? "";
  if (!trimmed) return null;
  for (let i = 0; i < trimmed.length; i += 1) {
    const code = trimmed.charCodeAt(i);
    if (code <= 0x20 || code === 0x7f) return null;
  }
  if (/\s/.test(trimmed)) return null;
  if (!/^https:\/\/[^/?#\\]/i.test(trimmed)) return null;
  try {
    const parsed = new URL(trimmed);
    if (parsed.protocol !== "https:") return null;
    if (!parsed.hostname) return null;
    if (parsed.username || parsed.password) return null;
    return parsed.toString();
  } catch {
    return null;
  }
}

export function deriveUpdateDialogViewModel(
  input: UpdateDialogInput,
): UpdateDialogViewModel {
  const phase: UpdateDialogPhase = input.restarting
    ? "restarting"
    : input.installing
      ? "installing"
      : "ready";
  const busy = phase !== "ready";
  const trustVerified = Boolean(input.info.verified_signature);
  const hasError = Boolean(input.error?.trim());
  const releaseNotes = input.info.release_notes?.trim() || null;

  const title =
    phase === "restarting"
      ? "Launching Installer"
      : phase === "installing"
        ? "Installing Update"
        : "Update Available";

  const subtitle =
    phase === "restarting"
      ? "Verification complete. Restarting automatically."
      : phase === "installing"
        ? "Installing the verified update package."
        : "A verified release is ready to install.";

  const primaryLabel =
    phase === "restarting"
      ? "Restarting…"
      : phase === "installing"
        ? "Installing…"
        : hasError
          ? "Retry Install"
          : "Install & Restart";

  const progressStatus =
    phase === "restarting"
      ? input.statusMessage?.trim() ||
        "Update verified — launching installer and restarting nuvioAir…"
      : phase === "installing"
        ? "Downloading installer and verifying SHA-256 integrity…"
        : null;

  const helperNote =
    phase === "installing"
      ? "Keep nuvioAir open until verification completes."
      : phase === "ready" && !releaseNotes
        ? "The installer is verified against its SHA-256 checksum before nuvioAir restarts."
        : null;

  return {
    phase,
    busy,
    title,
    subtitle,
    currentVersionLabel: formatVersionTag(input.info.current_version),
    latestVersionLabel: formatVersionTag(input.info.latest_version),
    trustLabel: trustVerified ? "Ed25519 signed" : "Signature unverified",
    trustVerified,
    primaryLabel,
    secondaryLabel: "Later",
    progressStatus,
    helperNote,
    releaseNotes,
    safeDownloadUrl: safeHttpsUrl(input.info.download_url),
  };
}
