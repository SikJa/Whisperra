import { useEffect, useMemo, useRef, useState } from "react";
import { AudioLines, Check, Cloud, Copy, Eye, EyeOff, LoaderCircle, Plug, Server, Trash2 } from "lucide-react";
import * as api from "./client";
import type { Settings, SttAuthMode, SttProfile, SttProviderKind, SttTestResult } from "./client";
import GroqKeyGuide from "./GroqKeyGuide";
import KeyRotation from "./KeyRotation";
import WhisperaSelect from "./WhisperaSelect";
import { credentialStore } from "./platform";
import "./stt-providers.css";

const GROQ_ID = "groq";

export const GROQ_MODELS = [
  { value: "whisper-large-v3-turbo", label: "Whisper Large v3 Turbo" },
  { value: "whisper-large-v3", label: "Whisper Large v3" },
] as const;

/** Protocols a custom endpoint can speak. Subscription providers (Codex,
 * Claude) are added from their own preset and always use the local session. */
const PROVIDER_KINDS: { value: SttProviderKind; label: string }[] = [
  { value: "openai_compat", label: "OpenAI-compatible (/audio/transcriptions)" },
  { value: "deepgram", label: "Deepgram (/listen)" },
  { value: "elevenlabs", label: "ElevenLabs (/speech-to-text)" },
];

const AUTH_MODES: { value: SttAuthMode; label: string }[] = [
  { value: "bearer", label: "Bearer token" },
  { value: "token", label: "Token (Deepgram)" },
  { value: "xi_api_key", label: "xi-api-key (ElevenLabs)" },
  { value: "header", label: "Cabecera personalizada" },
  { value: "none", label: "Sin autenticación" },
];

type PresetKey = "codex" | "claude" | "openai" | "deepgram" | "elevenlabs" | "local_http" | "custom";

export const PRESETS: { key: PresetKey; label: string; build: (id: string) => SttProfile }[] = [
  {
    key: "codex",
    label: "Codex",
    build: (id) => ({
      id,
      name: "Codex",
      kind: "codex",
      baseUrl: "",
      model: "gpt-transcribe",
      authMode: "none",
      authHeader: "",
      extraHeaders: {},
      responseFormat: "auto",
      timeoutSecs: 120,
    }),
  },
  {
    key: "claude",
    label: "Claude",
    build: (id) => ({
      id,
      name: "Claude",
      kind: "claude",
      baseUrl: "",
      model: "dictado",
      authMode: "none",
      authHeader: "",
      extraHeaders: {},
      responseFormat: "auto",
      timeoutSecs: 120,
    }),
  },
  {
    key: "openai",
    label: "OpenAI",
    build: (id) => ({
      id,
      name: "OpenAI",
      kind: "openai_compat",
      baseUrl: "https://api.openai.com/v1",
      model: "gpt-4o-transcribe",
      authMode: "bearer",
      authHeader: "",
      extraHeaders: {},
      responseFormat: "auto",
      timeoutSecs: 120,
    }),
  },
  {
    key: "deepgram",
    label: "Deepgram",
    build: (id) => ({
      id,
      name: "Deepgram Nova-3",
      kind: "deepgram",
      baseUrl: "https://api.deepgram.com/v1",
      model: "nova-3",
      authMode: "token",
      authHeader: "",
      extraHeaders: {},
      responseFormat: "auto",
      timeoutSecs: 120,
    }),
  },
  {
    key: "elevenlabs",
    label: "ElevenLabs",
    build: (id) => ({
      id,
      name: "ElevenLabs Scribe",
      kind: "elevenlabs",
      baseUrl: "https://api.elevenlabs.io/v1",
      model: "scribe_v2",
      authMode: "xi_api_key",
      authHeader: "",
      extraHeaders: {},
      responseFormat: "auto",
      timeoutSecs: 120,
    }),
  },
  {
    key: "local_http",
    label: "Servidor local",
    build: (id) => ({
      id,
      name: "Servidor local HTTP",
      kind: "openai_compat",
      baseUrl: "http://127.0.0.1:8000/v1",
      model: "whisper-1",
      authMode: "none",
      authHeader: "",
      extraHeaders: {},
      responseFormat: "auto",
      timeoutSecs: 120,
    }),
  },
  {
    key: "custom",
    label: "Personalizado",
    build: (id) => ({
      id,
      name: "Endpoint propio",
      kind: "openai_compat",
      baseUrl: "https://api.example.com/v1",
      model: "whisper-1",
      authMode: "bearer",
      authHeader: "",
      extraHeaders: {},
      responseFormat: "auto",
      timeoutSecs: 120,
    }),
  },
];

export const MAX_PROFILES = 32;

/** Default endpoint of each protocol, used when switching protocol on a profile
 * that still points at another protocol's default endpoint. */
const KIND_DEFAULTS: Record<SttProviderKind, { baseUrl: string; model: string }> = {
  openai_compat: { baseUrl: "https://api.openai.com/v1", model: "gpt-4o-transcribe" },
  deepgram: { baseUrl: "https://api.deepgram.com/v1", model: "nova-3" },
  elevenlabs: { baseUrl: "https://api.elevenlabs.io/v1", model: "scribe_v2" },
  codex: { baseUrl: "", model: "gpt-transcribe" },
  claude: { baseUrl: "", model: "dictado" },
};

export function isSubscriptionKind(kind: SttProviderKind): boolean {
  return kind === "codex" || kind === "claude";
}

function isSubscription(profile: SttProfile): boolean {
  return isSubscriptionKind(profile.kind);
}

/** How to connect a subscription provider: numbered steps with copyable commands.
 * Whispera only reads the CLI session; it never signs in or refreshes it itself. */
function SessionSteps({ kind, ready }: { kind: "codex" | "claude"; ready: boolean }) {
  const [copied, setCopied] = useState("");
  const copy = (command: string) => {
    void navigator.clipboard?.writeText(command).then(() => {
      setCopied(command);
      window.setTimeout(() => setCopied((value) => (value === command ? "" : value)), 1400);
    }).catch(() => {});
  };
  const Command = ({ value }: { value: string }) => (
    <button type="button" className="stt-step-cmd" onClick={() => copy(value)} aria-label={`Copiar ${value}`}>
      <code>{value}</code>
      {copied === value ? <Check size={13} /> : <Copy size={13} />}
    </button>
  );
  const name = kind === "codex" ? "Codex" : "Claude";
  return (
    <div className="stt-subscription-note" data-ready={ready}>
      <strong className="stt-steps-title">{ready ? `Sesión de ${name} conectada` : `Cómo conectar ${name}`}</strong>
      <p>
        {kind === "codex"
          ? "Whispera usa la sesión de Codex CLI de tu cuenta de ChatGPT. No hace falta clave API."
          : "Whispera usa la sesión de Claude Code de tu plan de Claude. No hace falta clave API."}
      </p>
      {!ready && (
        <ol className="stt-steps">
          {kind === "codex" ? (
            <>
              <li>Abrí una terminal y ejecutá <Command value="codex login" /></li>
              <li>Iniciá sesión con tu cuenta de ChatGPT en el navegador que se abre.</li>
              <li>Volvé acá y tocá <em>Probar conexión</em>.</li>
            </>
          ) : (
            <>
              <li>Abrí una terminal y ejecutá <Command value="claude" /> para abrir Claude Code.</li>
              <li>Si no tenés sesión o venció, ejecutá <Command value="/login" /> y entrá con la cuenta de tu suscripción de Claude (Pro o Max).</li>
              <li>Volvé acá y tocá <em>Probar conexión</em>.</li>
            </>
          )}
        </ol>
      )}
    </div>
  );
}

/** Keyless profiles (and subscription kinds, whose "key" status comes from the
 * CLI session) are ready without a stored API key. */
export function readyFor(profile: SttProfile, hasSavedKey: boolean): boolean {
  if (isSubscriptionKind(profile.kind)) return hasSavedKey;
  return profile.authMode === "none" || hasSavedKey;
}

/** Hop-by-hop and framing headers, same list as the backend's RESERVED_HEADERS. */
const RESERVED_HEADERS = new Set([
  "host",
  "content-length",
  "content-type",
  "transfer-encoding",
  "connection",
  "keep-alive",
  "proxy-connection",
  "te",
  "trailer",
  "upgrade",
  "expect",
]);

function isReservedHeader(name: string): boolean {
  return RESERVED_HEADERS.has(name.trim().toLowerCase());
}

function utf8Length(text: string): number {
  return new TextEncoder().encode(text).length;
}

/** Localhost, `.local` and RFC 1918 / loopback addresses only; link-local
 * (169.254.0.0/16) is deliberately rejected as in the UI security policy. */
function isLocalOrPrivateHost(host: string): boolean {
  const h = host
    .trim()
    .replace(/^\[/, "")
    .replace(/\]$/, "")
    .toLowerCase();
  if (h === "localhost" || h.endsWith(".local")) return true;
  const ipv4 = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/.exec(h);
  if (ipv4) {
    const octets = ipv4.slice(1).map(Number);
    if (octets.some((n) => n > 255)) return false;
    const [a, b] = octets;
    if (a === 127) return true; // 127.0.0.0/8
    if (a === 10) return true; // 10.0.0.0/8
    if (a === 172 && b >= 16 && b <= 31) return true; // 172.16.0.0/12
    if (a === 192 && b === 168) return true; // 192.168.0.0/16
    return false;
  }
  if (!h.includes(":")) return false;
  if (h === "::1") return true;
  const first = h.split(":")[0];
  if (!/^[0-9a-f]{1,4}$/.test(first)) return false;
  const hextet = parseInt(first, 16);
  return hextet >= 0xfc00 && hextet <= 0xfdff; // fc00::/7
}

type TextField = "name" | "baseUrl" | "model" | "authHeader" | "timeoutSecs";

/** Same limits the backend enforces in `SttProfile::validate`, checked before
 * committing so a half-typed value never reaches `save_settings` and blocks
 * every other pending setting. Returns the normalized value or an error. */
export function normalizeProfileField(field: TextField, raw: string): { value: string | number } | { error: string } {
  const text = raw.trim();
  switch (field) {
    case "name":
      if (!text || [...text].length > 80) return { error: "El nombre debe tener entre 1 y 80 caracteres" };
      return { value: text };
    case "model":
      // eslint-disable-next-line no-control-regex
      if (!text || utf8Length(text) > 160 || /[\u0000-\u001f\u007f]/.test(text)) return { error: "Indicá un modelo válido" };
      return { value: text };
    case "authHeader":
      if (!/^[A-Za-z0-9!#$%&'*+.^_`|~-]{1,100}$/.test(text) || isReservedHeader(text)) {
        return { error: "Nombre de cabecera inválido" };
      }
      return { value: text };
    case "timeoutSecs": {
      const n = Number(text.replace(",", "."));
      if (!text || !Number.isFinite(n)) return { error: "Indicá un número de segundos" };
      return { value: Math.min(300, Math.max(10, Math.round(n))) };
    }
    case "baseUrl": {
      if (!text) return { error: "URL inválida" };
      if (utf8Length(text) > 500) return { error: "URL demasiado larga" };
      let url: URL;
      try {
        url = new URL(text);
      } catch {
        return { error: "URL inválida" };
      }
      if (url.protocol !== "https:" && url.protocol !== "http:") return { error: "La URL debe empezar con https://" };
      if (url.protocol === "http:" && !isLocalOrPrivateHost(url.hostname)) {
        return { error: "Los endpoints remotos deben usar HTTPS (HTTP solo se permite en localhost o red local)" };
      }
      if (url.search || url.hash) return { error: "La URL base no puede llevar ? ni #" };
      if (url.username || url.password) return { error: "La URL no puede incluir usuario ni contraseña" };
      return { value: text.replace(/\/+$/, "") };
    }
  }
}

export function defaultGroqProfile(model?: string): SttProfile {
  return {
    id: GROQ_ID,
    name: "Groq",
    kind: "openai_compat",
    baseUrl: "https://api.groq.com/openai/v1",
    model: model?.trim() || "whisper-large-v3-turbo",
    authMode: "bearer",
    authHeader: "",
    extraHeaders: {},
    responseFormat: "auto",
    timeoutSecs: 120,
  };
}

export function resolveActiveSttProfile(settings: Settings): SttProfile {
  const activeId = (settings.activeSttProfile ?? "").trim() || GROQ_ID;
  const custom = (settings.sttProfiles ?? []).find((p) => p.id === activeId);
  return custom ?? defaultGroqProfile(settings.model);
}

type Brand = "groq" | "codex" | "claude" | "openai" | "elevenlabs" | "deepgram" | "local" | "custom";

function profileBrand(profile: SttProfile): Brand {
  if (profile.id === GROQ_ID || /groq\.com/.test(profile.baseUrl)) return "groq";
  if (profile.kind === "codex") return "codex";
  if (profile.kind === "claude") return "claude";
  if (profile.kind === "deepgram") return "deepgram";
  if (profile.kind === "elevenlabs") return "elevenlabs";
  if (/api\.openai\.com/.test(profile.baseUrl)) return "openai";
  if (profile.baseUrl.startsWith("http://")) return "local";
  return "custom";
}

const PRESET_BRAND: Record<PresetKey, Brand> = {
  codex: "codex",
  claude: "claude",
  openai: "openai",
  deepgram: "deepgram",
  elevenlabs: "elevenlabs",
  local_http: "local",
  custom: "custom",
};

/** Provider logo, tinted with the text color through a CSS mask. */
function BrandMark({ brand }: { brand: Brand }) {
  if (brand === "deepgram") return <AudioLines className="stt-brand" aria-hidden="true" />;
  if (brand === "local") return <Server className="stt-brand" aria-hidden="true" />;
  if (brand === "custom") return <Plug className="stt-brand" aria-hidden="true" />;
  return (
    <span
      className="stt-brand stt-brand-logo"
      aria-hidden="true"
      style={{ "--brand-src": `url(/model-icons/${brand}.svg)` } as React.CSSProperties}
    />
  );
}

/** Custom endpoints are the only providers whose name and protocol are editable. */
function isCustomEndpoint(profile: SttProfile): boolean {
  if (/^(custom|local_http)(-|$)/.test(profile.id)) return true;
  const brand = profileBrand(profile);
  return brand === "custom" || brand === "local";
}

function hostFromUrl(raw: string): string {
  try {
    return new URL(raw).host;
  } catch {
    return raw;
  }
}

export function SttProviders({
  settings,
  patch,
  keyConfigured,
  onNotice,
  onRefresh,
  onReadyChange,
  compact = false,
  savedVersion = 0,
}: {
  settings: Settings;
  patch: (value: Partial<Settings>) => void;
  keyConfigured: boolean;
  onNotice: (message: string) => void;
  onRefresh: () => Promise<unknown>;
  /** Live readiness of the active provider (key saved or keyless), so sibling
   * panels do not show the stale `keyConfigured` of the last snapshot. */
  onReadyChange?: (ready: boolean) => void;
  compact?: boolean;
  /** Incremented after each successful settings save; triggers status refresh. */
  savedVersion?: number;
}) {
  const [expanded, setExpanded] = useState(!compact);
  useEffect(() => {
    setExpanded(!compact);
  }, [compact]);

  const [keyMap, setKeyMap] = useState<Record<string, boolean>>({});
  const [statusesLoaded, setStatusesLoaded] = useState(false);
  const [keyDraft, setKeyDraft] = useState("");
  const [showKey, setShowKey] = useState(false);
  const [savingKey, setSavingKey] = useState(false);
  const [testing, setTesting] = useState(false);
  const [testResult, setTestResult] = useState<SttTestResult | null>(null);
  // Uncommitted text of the active profile's fields, committed on blur / Enter.
  const [edits, setEdits] = useState<Partial<Record<TextField, string>>>({});
  const [fieldErrors, setFieldErrors] = useState<Partial<Record<TextField, string>>>({});
  const statusRequest = useRef(0);

  const customProfiles = settings.sttProfiles ?? [];
  const activeId = (settings.activeSttProfile ?? "").trim() || GROQ_ID;
  const profiles = useMemo<SttProfile[]>(() => {
    const groqEntry = customProfiles.find((p) => p.id === GROQ_ID) ?? defaultGroqProfile(settings.model);
    const others = customProfiles.filter((p) => p.id !== GROQ_ID);
    return [groqEntry, ...others];
  }, [customProfiles, settings.model]);

  const active = profiles.find((p) => p.id === activeId) ?? profiles[0];
  const isGroq = active.id === GROQ_ID;

  const refreshStatuses = () => {
    if (!api.native) return;
    // Only the newest request may write: an older reply must not undo a key
    // that was saved or deleted while it was in flight.
    const request = ++statusRequest.current;
    void api
      .sttProfileStatuses()
      .then((list) => {
        if (request !== statusRequest.current) return;
        // Profiles not saved yet are absent from the backend: keep what we know.
        setKeyMap((prev) => {
          const next: Record<string, boolean> = { ...prev };
          for (const item of list) next[item.id] = item.hasKey;
          return next;
        });
        setStatusesLoaded(true);
      })
      .catch(() => {});
  };

  const profilesSignature = customProfiles.map((p) => `${p.id}:${p.kind}`).join(",");
  useEffect(() => {
    // Re-read after a profile change and after each completed save, so the
    // backend session status reflects what was just persisted.
    refreshStatuses();
  }, [profilesSignature, keyConfigured, savedVersion]);

  useEffect(() => {
    setKeyDraft("");
    setShowKey(false);
    setTestResult(null);
    setEdits({});
    setFieldErrors({});
  }, [active.id]);

  const hasSavedKey = (id: string) => {
    if (id in keyMap) return keyMap[id];
    // Until the keyring statuses arrive, the snapshot's flag is the best guess
    // for the active profile; afterwards a missing id is a profile that has
    // not been saved yet, so it cannot have a key.
    return !statusesLoaded && id === active.id ? keyConfigured : false;
  };

  const activeHasKey = hasSavedKey(active.id);
  const activeReady = readyFor(active, activeHasKey);

  useEffect(() => {
    onReadyChange?.(activeReady);
  }, [activeReady, onReadyChange]);

  const nextProfileId = (prefix: string) => {
    const existing = new Set(profiles.map((p) => p.id));
    if (!existing.has(prefix)) return prefix;
    for (let i = 2; i < 64; i += 1) {
      const candidate = `${prefix}-${i}`;
      if (!existing.has(candidate)) return candidate;
    }
    return `${prefix}-${Date.now()}`;
  };

  const addPreset = (key: PresetKey) => {
    const preset = PRESETS.find((p) => p.key === key);
    if (!preset) return;
    if (customProfiles.length >= MAX_PROFILES) {
      onNotice(`Podés tener hasta ${MAX_PROFILES} proveedores; eliminá alguno para agregar otro`);
      return;
    }
    const created = preset.build(nextProfileId(key));
    const nextList = [...customProfiles, created];
    patch({ sttProfiles: nextList, activeSttProfile: created.id });
    setExpanded(true);
  };

  const updateActiveProfile = (change: Partial<SttProfile>) => {
    if (isGroq) return;
    const nextList = customProfiles.map((p) => (p.id === active.id ? { ...p, ...change } : p));
    patch({ sttProfiles: nextList });
  };

  const fieldValue = (field: TextField) => edits[field] ?? String(active[field]);

  const editField = (field: TextField, value: string) => {
    setEdits((prev) => ({ ...prev, [field]: value }));
    setFieldErrors((prev) => (prev[field] ? { ...prev, [field]: undefined } : prev));
  };

  const commitField = (field: TextField) => {
    const raw = edits[field];
    if (raw === undefined) return;
    const result = normalizeProfileField(field, raw);
    if ("error" in result) {
      setFieldErrors((prev) => ({ ...prev, [field]: result.error }));
      return;
    }
    setEdits((prev) => {
      const next = { ...prev };
      delete next[field];
      return next;
    });
    setFieldErrors((prev) => ({ ...prev, [field]: undefined }));
    if (result.value !== active[field]) updateActiveProfile({ [field]: result.value } as Partial<SttProfile>);
  };

  const revertField = (field: TextField) => {
    setEdits((prev) => {
      const next = { ...prev };
      delete next[field];
      return next;
    });
    setFieldErrors((prev) => ({ ...prev, [field]: undefined }));
  };

  const fieldProps = (field: TextField) => ({
    value: fieldValue(field),
    "aria-invalid": fieldErrors[field] ? true : undefined,
    "aria-describedby": fieldErrors[field] ? `stt-${field}-error` : undefined,
    onChange: (e: React.ChangeEvent<HTMLInputElement>) => editField(field, e.target.value),
    onBlur: () => commitField(field),
    onKeyDown: (e: React.KeyboardEvent<HTMLInputElement>) => {
      if (e.key === "Enter") {
        e.preventDefault();
        commitField(field);
      } else if (e.key === "Escape" && edits[field] !== undefined) {
        e.preventDefault();
        revertField(field);
      }
    },
  });

  const fieldError = (field: TextField) =>
    fieldErrors[field] ? (
      <span className="stt-field-error" id={`stt-${field}-error`} role="alert">
        {fieldErrors[field]}
      </span>
    ) : null;

  /** The active profile as currently typed, for the connection test. */
  const typedProfile = (): SttProfile => {
    const typed: SttProfile = { ...active };
    for (const field of Object.keys(edits) as TextField[]) {
      const result = normalizeProfileField(field, edits[field] ?? "");
      if ("value" in result) (typed as unknown as Record<string, unknown>)[field] = result.value;
    }
    return typed;
  };

  const removeProfile = async (id: string) => {
    if (id === GROQ_ID) return;
    const nextList = customProfiles.filter((p) => p.id !== id);
    const nextActive = activeId === id ? GROQ_ID : activeId;
    patch({ sttProfiles: nextList, activeSttProfile: nextActive });
    setKeyMap((prev) => {
      const next = { ...prev };
      delete next[id];
      return next;
    });
    if (api.native) {
      try {
        await api.deleteSttProfileKey(id);
        refreshStatuses();
      } catch {
        /* Profile was removed; missing keyring entry is harmless. */
      }
    }
  };

  const saveKeyForActive = async (automatic = false) => {
    const trimmed = keyDraft.trim();
    if (!trimmed || !api.native || savingKey) return;
    // Capture the target now: the user may pick another profile while it saves.
    const targetId = active.id;
    setSavingKey(true);
    try {
      if (targetId === GROQ_ID) {
        await api.saveKey(trimmed);
      } else {
        await api.saveSttProfileKey(targetId, trimmed);
      }
      setKeyDraft((draft) => (draft.trim() === trimmed ? "" : draft));
      setKeyMap((prev) => ({ ...prev, [targetId]: true }));
      await onRefresh();
      onNotice(
        automatic
          ? `Clave guardada automáticamente en ${credentialStore}`
          : `Clave guardada en ${credentialStore}`
      );
    } catch (e) {
      onNotice(String(e));
    } finally {
      setSavingKey(false);
    }
  };

  const removeKeyForActive = async () => {
    if (!api.native || savingKey) return;
    const targetId = active.id;
    setSavingKey(true);
    try {
      await api.deleteSttProfileKey(targetId);
      setKeyMap((prev) => ({ ...prev, [targetId]: false }));
      await onRefresh();
      onNotice("Clave eliminada del almacén seguro");
    } catch (e) {
      onNotice(String(e));
    } finally {
      setSavingKey(false);
    }
  };

  const runTest = async () => {
    if (!api.native || testing) return;
    setTesting(true);
    setTestResult(null);
    try {
      const result = await api.testSttProfile(typedProfile(), keyDraft);
      setTestResult(result);
    } catch (e) {
      setTestResult({ ok: false, status: 0, latencyMs: 0, message: String(e) });
    } finally {
      setTesting(false);
    }
  };

  const backupSummary = `${active.name} · ${isSubscription(active) ? "sesión de suscripción" : active.model}`;

  if (compact && !expanded) {
    return (
      <div className="stt-section" data-compact="true">
        <div className="eng-head"><h3>Respaldo en la nube</h3></div>
        <div className="swift-group">
          <div className="stt-compact-toggle">
            <Cloud size={16} className="stt-compact-icon" />
            <span className="stt-compact-copy">
              <strong>Proveedor de respaldo</strong>
              <small>{backupSummary}</small>
            </span>
            <span className="swift-status" data-tone={activeReady ? "ok" : "warn"}>
              {activeReady ? "Listo" : "Incompleto"}
            </span>
            <button type="button" className="local-model-action" data-variant="subtle" onClick={() => setExpanded(true)}>
              <span>Configurar</span>
            </button>
          </div>
        </div>
      </div>
    );
  }

  return (
    <div className="stt-section">
      <div className="eng-head">
        <h3>{compact ? "Respaldo en la nube" : "Proveedores"}</h3>
        {compact && (
          <button type="button" className="local-model-action" data-variant="subtle" onClick={() => setExpanded(false)}>
            <span>Ocultar</span>
          </button>
        )}
      </div>

      <div className="swift-group" role="radiogroup" aria-label="Proveedor de transcripción activo">
        {profiles.map((profile) => {
          const selected = profile.id === active.id;
          const subscription = isSubscription(profile);
          const keyless = profile.authMode === "none";
          const ready = readyFor(profile, hasSavedKey(profile.id));
          return (
            <div className="stt-row" key={profile.id} data-selected={selected}>
              <button
                type="button"
                className="stt-row-pick"
                role="radio"
                aria-checked={selected}
                onClick={() => patch({ activeSttProfile: profile.id })}
              >
                <span className="stt-row-radio" aria-hidden="true">{selected && <Check size={11} strokeWidth={3} />}</span>
                <BrandMark brand={profileBrand(profile)} />
                <span className="stt-row-copy">
                  <span className="stt-row-title">
                    <span>{profile.name}</span>
                  </span>
                  <small>
                    {subscription
                      ? profile.kind === "codex"
                        ? "Usa tu sesión de Codex CLI (ChatGPT)"
                        : "Usa tu sesión de Claude Code"
                      : `${profile.model} · ${hostFromUrl(profile.baseUrl)}`}
                  </small>
                </span>
              </button>
              <span className="swift-status" data-tone={ready ? "ok" : "warn"}>
                {subscription
                  ? ready
                    ? "Sesión lista"
                    : "Falta sesión"
                  : keyless
                    ? "Sin clave"
                    : ready
                      ? "Conectado"
                      : "Falta clave"}
              </span>
              {profile.id !== GROQ_ID ? (
                <button
                  type="button"
                  className="stt-row-remove"
                  aria-label={`Eliminar proveedor ${profile.name}`}
                  onClick={() => void removeProfile(profile.id)}
                >
                  <Trash2 size={14} />
                </button>
              ) : (
                <span className="stt-row-remove-slot" aria-hidden="true" />
              )}
            </div>
          );
        })}
      </div>

      <div className="eng-head">
        <h3>Conexión de {active.name}</h3>
      </div>
      <div className="swift-group stt-detail">
        {isGroq ? (
          <>
            <div className="form-row">
              <label htmlFor="model">Modelo</label>
              <WhisperaSelect
                id="model"
                label="Modelo"
                value={settings.model}
                onChange={(model) => patch({ model })}
                options={GROQ_MODELS}
              />
            </div>
            <div className="swift-row">
              <label htmlFor="key">
                Clave API de Groq
                <span>{activeHasKey ? `Almacenada en ${credentialStore}` : credentialStore}</span>
              </label>
              <div className="swift-key-controls">
                <input
                  id="key"
                  aria-label="Clave API de Groq"
                  type={showKey ? "text" : "password"}
                  autoComplete="off"
                  value={keyDraft}
                  placeholder={activeHasKey ? "••••••••••••••••" : "gsk_…"}
                  onChange={(e) => setKeyDraft(e.target.value)}
                  onBlur={() => {
                    if (keyDraft.trim() && api.native) void saveKeyForActive(true);
                  }}
                />
                <button
                  type="button"
                  aria-label={showKey ? "Ocultar clave" : "Mostrar clave"}
                  title={showKey ? "Ocultar clave" : "Mostrar clave"}
                  onClick={() => setShowKey((v) => !v)}
                >
                  {showKey ? <EyeOff size={15} /> : <Eye size={15} />}
                </button>
                {keyDraft.trim() && (
                  <button
                    type="button"
                    className="swift-primary"
                    disabled={savingKey || !api.native}
                    onClick={() => void saveKeyForActive()}
                  >
                    Guardar
                  </button>
                )}
              </div>
            </div>
            {activeHasKey && (
              <KeyRotation profileId={GROQ_ID} providerName="Groq" onChanged={() => void onRefresh()} />
            )}
            {!compact && !location.pathname.endsWith("/ajustes.html") && (
              <div className="swift-guide-wrap">
                <GroqKeyGuide />
              </div>
            )}
          </>
        ) : (
          <>
            {isCustomEndpoint(active) && (
              <>
            <div className="form-row">
              <label htmlFor="stt-name">
                Nombre
                {fieldError("name")}
              </label>
              <input
                id="stt-name"
                className="stt-field-input"
                type="text"
                maxLength={80}
                {...fieldProps("name")}
              />
            </div>
            <div className="form-row">
              <label htmlFor="stt-kind">Protocolo</label>
              <WhisperaSelect
                id="stt-kind"
                label="Protocolo"
                value={active.kind}
                onChange={(kind) => {
                  if (kind === active.kind) return;
                  const leavingSubscription = isSubscription(active);
                  const enteringSubscription = isSubscriptionKind(kind);
                  const change: Partial<SttProfile> = { kind };
                  if (enteringSubscription) {
                    change.authMode = "none";
                    change.authHeader = "";
                    change.extraHeaders = {};
                    change.baseUrl = KIND_DEFAULTS[kind].baseUrl;
                    change.model = KIND_DEFAULTS[kind].model;
                    revertField("baseUrl");
                    revertField("model");
                    revertField("authHeader");
                  } else {
                    change.authMode =
                      kind === "deepgram"
                        ? "token"
                        : kind === "elevenlabs"
                          ? "xi_api_key"
                          : leavingSubscription ||
                              active.authMode === "token" ||
                              active.authMode === "xi_api_key"
                            ? "bearer"
                            : active.authMode;
                    const previous = KIND_DEFAULTS[active.kind];
                    const onDefaultEndpoint =
                      leavingSubscription || active.baseUrl.replace(/\/+$/, "") === previous.baseUrl;
                    if (onDefaultEndpoint) {
                      change.baseUrl = KIND_DEFAULTS[kind].baseUrl;
                      if (leavingSubscription || active.model === previous.model) {
                        change.model = KIND_DEFAULTS[kind].model;
                      }
                      revertField("baseUrl");
                      if (change.model) revertField("model");
                    }
                  }
                  updateActiveProfile(change);
                }}
                options={PROVIDER_KINDS}
              />
            </div>
              </>
            )}
            {isSubscription(active) ? (
              <SessionSteps kind={active.kind === "codex" ? "codex" : "claude"} ready={readyFor(active, hasSavedKey(active.id))} />
            ) : (
              <>
                {isCustomEndpoint(active) && <div className="form-row">
                  <label htmlFor="stt-url">
                    URL base
                    <span>HTTPS en internet; HTTP permitido en localhost o red local</span>
                    {fieldError("baseUrl")}
                  </label>
                  <input
                    id="stt-url"
                    className="stt-field-input"
                    type="url"
                    spellCheck={false}
                    placeholder="https://api.openai.com/v1"
                    {...fieldProps("baseUrl")}
                  />
                </div>}
                <div className="form-row">
                  <label htmlFor="stt-model">
                    Modelo
                    {fieldError("model")}
                  </label>
                  <input
                    id="stt-model"
                    className="stt-field-input"
                    type="text"
                    spellCheck={false}
                    placeholder="gpt-4o-transcribe"
                    {...fieldProps("model")}
                  />
                </div>
                {isCustomEndpoint(active) && <div className="form-row">
                  <label htmlFor="stt-auth">Autenticación</label>
                  <WhisperaSelect
                    id="stt-auth"
                    label="Autenticación"
                    value={active.authMode}
                    onChange={(authMode) =>
                      // A custom header with no name would fail validation and block autosave.
                      updateActiveProfile(
                        authMode === "header" && !active.authHeader.trim()
                          ? { authMode, authHeader: "api-key" }
                          : { authMode }
                      )
                    }
                    options={AUTH_MODES}
                  />
                </div>}
                {active.authMode === "header" && (
                  <div className="form-row">
                    <label htmlFor="stt-auth-header">
                      Cabecera de clave
                      {fieldError("authHeader")}
                    </label>
                    <input
                      id="stt-auth-header"
                      className="stt-field-input"
                      type="text"
                      spellCheck={false}
                      placeholder="api-key"
                      {...fieldProps("authHeader")}
                    />
                  </div>
                )}
                {active.authMode !== "none" && (
                  <div className="swift-row">
                    <label htmlFor="stt-api-key">
                      Clave API
                      <span>{activeHasKey ? `Almacenada en ${credentialStore}` : credentialStore}</span>
                    </label>
                    <div className="swift-key-controls">
                      <input
                        id="stt-api-key"
                        aria-label={`Clave API de ${active.name}`}
                        type={showKey ? "text" : "password"}
                        autoComplete="off"
                        value={keyDraft}
                        placeholder={activeHasKey ? "••••••••••••••••" : "Pegá tu clave…"}
                        onChange={(e) => setKeyDraft(e.target.value)}
                      />
                      <button
                        type="button"
                        aria-label={showKey ? "Ocultar clave" : "Mostrar clave"}
                        onClick={() => setShowKey((v) => !v)}
                      >
                        {showKey ? <EyeOff size={15} /> : <Eye size={15} />}
                      </button>
                      {keyDraft.trim() ? (
                        <button
                          type="button"
                          className="swift-primary"
                          disabled={savingKey || !api.native}
                          onClick={() => void saveKeyForActive()}
                        >
                          Guardar
                        </button>
                      ) : activeHasKey ? (
                        <button
                          type="button"
                          disabled={savingKey || !api.native}
                          onClick={() => void removeKeyForActive()}
                          aria-label="Borrar clave guardada"
                          title="Borrar clave guardada"
                        >
                          <Trash2 size={14} />
                        </button>
                      ) : null}
                    </div>
                  </div>
                )}
                {active.authMode !== "none" && activeHasKey && (
                  <KeyRotation profileId={active.id} providerName={active.name} onChanged={() => void onRefresh()} />
                )}
              </>
            )}
          </>
        )}

        <div className="stt-test-bar">
          <div className="stt-test-actions">
            <button
              type="button"
              className="local-model-action"
              data-variant="subtle"
              disabled={!api.native || testing}
              onClick={() => void runTest()}
            >
              {testing ? <LoaderCircle size={14} className="update-spinner" /> : <Plug size={14} />}
              <span>Probar conexión</span>
            </button>
          </div>
          {testResult && (
            <span className="stt-test-result" role="status" data-ok={testResult.ok}>
              {testResult.message}
            </span>
          )}
        </div>
      </div>

      <div className="eng-head">
        <h3>Agregar proveedor</h3>
      </div>
      <div className="stt-presets" role="group" aria-label="Agregar proveedor">
        {PRESETS.map((preset) => (
          <button
            key={preset.key}
            type="button"
            className="stt-preset-btn"
            onClick={() => addPreset(preset.key)}
          >
            <BrandMark brand={PRESET_BRAND[preset.key]} />
            <span>{preset.label}</span>
          </button>
        ))}
      </div>
    </div>
  );
}
