// Persisted settings live in Rust (`settings.json` next to the app data). The frontend loads
// them once on startup and saves every change through the `get_settings` / `save_settings`
// commands. Old versions kept values in localStorage; `loadSettings` migrates them once.

import { invoke } from "@tauri-apps/api/core";

import { normalizeLanguageSetting, type LanguageSetting } from "../i18n";
import { normalizeThemeSetting, type ThemeSetting } from "../theme";
import type { UpdateItem } from "./ipc";

export type SourceKey =
  | "windows_update"
  | "nvidia"
  | "amd"
  | "intel"
  | "catalog"
  | "winget";

export interface SourceSettings {
  windows_update: boolean;
  nvidia: boolean;
  amd: boolean;
  intel: boolean;
  catalog: boolean;
  winget: boolean;
}

export interface IgnoredUpdate {
  id: string;
  name: string;
  version: string;
}

export interface Settings {
  language: LanguageSetting;
  theme: ThemeSetting;
  autoScan: boolean;
  autoAppUpdates: boolean;
  backgroundChecks: boolean;
  backgroundIntervalHours: number;
  startMinimized: boolean;
  autoUpdateSoftware: boolean;
  autoUpdateSelected: string[];
  sources: SourceSettings;
  backupRetention: number;
  ignored: IgnoredUpdate[];
}

export const BACKGROUND_INTERVAL_OPTIONS = [1, 3, 6, 12, 24] as const;
export const DEFAULT_BACKGROUND_INTERVAL_HOURS = 3;
export const BACKUP_RETENTION_OPTIONS = [1, 3, 5, 10] as const;
export const DEFAULT_BACKUP_RETENTION = 3;

export const DEFAULT_SETTINGS: Settings = {
  language: "auto",
  theme: "system",
  autoScan: true,
  autoAppUpdates: true,
  backgroundChecks: true,
  backgroundIntervalHours: DEFAULT_BACKGROUND_INTERVAL_HOURS,
  startMinimized: true,
  autoUpdateSoftware: false,
  autoUpdateSelected: [],
  sources: {
    windows_update: true,
    nvidia: true,
    amd: true,
    intel: true,
    catalog: true,
    winget: true,
  },
  backupRetention: DEFAULT_BACKUP_RETENTION,
  ignored: [],
};

const MIGRATION_KEY = "drivyn.settingsMigrated";
const LEGACY_KEYS = [
  "drivyn.lang",
  "drivyn.theme",
  "drivyn.autoScan",
  "drivyn.autoAppUpdates",
  "drivyn.backgroundChecks",
  "drivyn.backgroundIntervalHours",
  "drivyn.startMinimized",
  "drivyn.ignoredUpdates",
];

export function ignoredKey(id: string, version: string): string {
  return `${id}@${version}`;
}

/** Parses ignored-update entries defensively; invalid entries are dropped and duplicates merged. */
export function parseIgnoredUpdatesValue(data: unknown): IgnoredUpdate[] {
  if (!Array.isArray(data)) {
    return [];
  }
  const seen = new Set<string>();
  const result: IgnoredUpdate[] = [];
  for (const entry of data) {
    if (!entry || typeof entry !== "object") {
      continue;
    }
    const item = entry as Record<string, unknown>;
    if (typeof item.id !== "string" || typeof item.version !== "string") {
      continue;
    }
    const id = item.id.trim();
    const version = item.version.trim();
    if (!id || !version) {
      continue;
    }
    const key = ignoredKey(id, version);
    if (seen.has(key)) {
      continue;
    }
    seen.add(key);
    const name =
      typeof item.name === "string" && item.name.trim() ? item.name.trim() : id;
    result.push({ id, name, version });
  }
  return result;
}

export function parseIgnoredUpdates(raw: string | null | undefined): IgnoredUpdate[] {
  if (!raw) {
    return [];
  }
  try {
    return parseIgnoredUpdatesValue(JSON.parse(raw));
  } catch {
    return [];
  }
}

export function isUpdateIgnored(
  list: IgnoredUpdate[],
  id: string,
  availableVersion: string,
): boolean {
  return isUpdateIgnoredVersion(list, id, availableVersion);
}

function isUpdateIgnoredVersion(
  list: IgnoredUpdate[],
  id: string,
  availableVersion: string,
): boolean {
  const key = ignoredKey(id, availableVersion);
  return list.some((entry) => ignoredKey(entry.id, entry.version) === key);
}

/** Updates that are still actionable: everything except user-ignored items. */
export function filterIgnoredUpdates<T extends { id: string; availableVersion: string }>(
  items: T[],
  ignored: IgnoredUpdate[],
): T[] {
  if (ignored.length === 0) {
    return items;
  }
  return items.filter((item) => !isUpdateIgnored(ignored, item.id, item.availableVersion));
}

/** Adds an update to the ignored list (no-op when it is already there). */
export function addIgnoredUpdate(list: IgnoredUpdate[], entry: IgnoredUpdate): IgnoredUpdate[] {
  if (isUpdateIgnored(list, entry.id, entry.version)) {
    return list;
  }
  return [...list, entry];
}

/** Removes one ignored update by key. */
export function removeIgnoredUpdate(list: IgnoredUpdate[], entry: IgnoredUpdate): IgnoredUpdate[] {
  const key = ignoredKey(entry.id, entry.version);
  return list.filter((item) => ignoredKey(item.id, item.version) !== key);
}

function booleanOr(value: unknown, fallback: boolean): boolean {
  return typeof value === "boolean" ? value : fallback;
}

/** Validates and fills every setting, tolerating partial or corrupted input. */
export function normalizeSettings(raw: unknown): Settings {
  const input = raw && typeof raw === "object" ? (raw as Record<string, unknown>) : {};
  const rawSources =
    input.sources && typeof input.sources === "object"
      ? (input.sources as Record<string, unknown>)
      : {};
  const interval = Number(input.backgroundIntervalHours);
  const retention = Number(input.backupRetention);
  const selected = Array.isArray(input.autoUpdateSelected)
    ? Array.from(
        new Set(
          input.autoUpdateSelected
            .filter((value): value is string => typeof value === "string")
            .map((value) => value.trim())
            .filter((value) => value.length > 0),
        ),
      )
    : [];
  return {
    language: normalizeLanguageSetting(
      typeof input.language === "string" ? input.language : undefined,
    ),
    theme: normalizeThemeSetting(typeof input.theme === "string" ? input.theme : undefined),
    autoScan: booleanOr(input.autoScan, DEFAULT_SETTINGS.autoScan),
    autoAppUpdates: booleanOr(input.autoAppUpdates, DEFAULT_SETTINGS.autoAppUpdates),
    backgroundChecks: booleanOr(input.backgroundChecks, DEFAULT_SETTINGS.backgroundChecks),
    backgroundIntervalHours: (BACKGROUND_INTERVAL_OPTIONS as readonly number[]).includes(interval)
      ? interval
      : DEFAULT_BACKGROUND_INTERVAL_HOURS,
    startMinimized: booleanOr(input.startMinimized, DEFAULT_SETTINGS.startMinimized),
    autoUpdateSoftware: booleanOr(input.autoUpdateSoftware, DEFAULT_SETTINGS.autoUpdateSoftware),
    autoUpdateSelected: selected,
    sources: {
      windows_update: booleanOr(rawSources.windows_update, true),
      nvidia: booleanOr(rawSources.nvidia, true),
      amd: booleanOr(rawSources.amd, true),
      intel: booleanOr(rawSources.intel, true),
      catalog: booleanOr(rawSources.catalog, true),
      winget: booleanOr(rawSources.winget, true),
    },
    backupRetention: (BACKUP_RETENTION_OPTIONS as readonly number[]).includes(retention)
      ? retention
      : DEFAULT_BACKUP_RETENTION,
    ignored: parseIgnoredUpdatesValue(input.ignored),
  };
}

function storageGet(key: string): string | null {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}

function storageRemove(key: string): void {
  try {
    localStorage.removeItem(key);
  } catch {
    // Ignore storage errors.
  }
}

/** Applies legacy localStorage values (0.6.x and earlier) on top of base settings. */
export function applyLegacySettings(base: Settings): { settings: Settings; hadLegacy: boolean } {
  let hadLegacy = false;
  const next: Settings = { ...base, sources: { ...base.sources }, ignored: [...base.ignored] };

  const language = storageGet("drivyn.lang");
  if (language !== null) {
    next.language = normalizeLanguageSetting(language);
    hadLegacy = true;
  }
  const theme = storageGet("drivyn.theme");
  if (theme !== null) {
    next.theme = normalizeThemeSetting(theme);
    hadLegacy = true;
  }
  const legacyBool = (key: string, apply: (value: boolean) => void) => {
    const raw = storageGet(key);
    if (raw !== null) {
      apply(raw !== "off");
      hadLegacy = true;
    }
  };
  legacyBool("drivyn.autoScan", (value) => (next.autoScan = value));
  legacyBool("drivyn.autoAppUpdates", (value) => (next.autoAppUpdates = value));
  legacyBool("drivyn.backgroundChecks", (value) => (next.backgroundChecks = value));
  legacyBool("drivyn.startMinimized", (value) => (next.startMinimized = value));

  const interval = storageGet("drivyn.backgroundIntervalHours");
  if (interval !== null) {
    const parsed = Number.parseInt(interval, 10);
    next.backgroundIntervalHours = (BACKGROUND_INTERVAL_OPTIONS as readonly number[]).includes(
      parsed,
    )
      ? parsed
      : DEFAULT_BACKGROUND_INTERVAL_HOURS;
    hadLegacy = true;
  }
  const ignored = storageGet("drivyn.ignoredUpdates");
  if (ignored !== null) {
    next.ignored = parseIgnoredUpdates(ignored);
    hadLegacy = true;
  }
  return { settings: normalizeSettings(next), hadLegacy };
}

/**
 * Loads settings from Rust and performs the one-time migration of legacy localStorage values.
 * Falls back to defaults when IPC is unavailable (browser tests/preview).
 */
export async function loadSettings(): Promise<Settings> {
  let base = normalizeSettings(DEFAULT_SETTINGS);
  let fromRust = false;
  try {
    base = normalizeSettings(await invoke<unknown>("get_settings"));
    fromRust = true;
  } catch {
    // IPC unavailable (browser preview/tests): use defaults and legacy values.
  }
  const migrated = storageGet(MIGRATION_KEY) === "1";
  if (!migrated) {
    const { settings: merged, hadLegacy } = applyLegacySettings(base);
    base = merged;
    if (hadLegacy && fromRust) {
      try {
        base = normalizeSettings(await invoke<unknown>("save_settings", { settings: base }));
      } catch {
        // Keep the merged settings in memory even if saving failed.
      }
    }
    try {
      localStorage.setItem(MIGRATION_KEY, "1");
    } catch {
      // Ignore storage errors.
    }
    for (const key of LEGACY_KEYS) {
      storageRemove(key);
    }
  }
  return base;
}

/** Updates that the UI should install automatically after a scan (winget programs only). */
export function eligibleAutoUpdateIds(items: UpdateItem[], settings: Settings): string[] {
  if (!settings.autoUpdateSoftware) {
    return [];
  }
  return items
    .filter(
      (item) =>
        item.kind === "software" &&
        item.source === "winget" &&
        !isUpdateIgnored(settings.ignored, item.id, item.availableVersion) &&
        (settings.autoUpdateSelected.length === 0 ||
          settings.autoUpdateSelected.includes(item.id)),
    )
    .map((item) => item.id);
}

const SETTINGS_KEYS = [
  "language",
  "theme",
  "autoScan",
  "autoAppUpdates",
  "backgroundChecks",
  "backgroundIntervalHours",
  "startMinimized",
  "autoUpdateSoftware",
  "autoUpdateSelected",
  "sources",
  "backupRetention",
  "ignored",
] as const;

/** Parses pasted settings JSON; returns null when it is not a Drivyn settings object. */
export function parseSettingsImport(text: string): unknown | null {
  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch {
    return null;
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    return null;
  }
  const record = parsed as Record<string, unknown>;
  const hasKnownKey = SETTINGS_KEYS.some((key) => key in record);
  if (!hasKnownKey) {
    return null;
  }
  if ("sources" in record && (!record.sources || typeof record.sources !== "object")) {
    return null;
  }
  if ("ignored" in record && !Array.isArray(record.ignored)) {
    return null;
  }
  return parsed;
}

/** Persists settings through Rust (which normalizes and applies them to tray/background). */
export async function saveSettings(settings: Settings): Promise<Settings> {
  const normalized = normalizeSettings(settings);
  return normalizeSettings(await invoke<unknown>("save_settings", { settings: normalized }));
}
