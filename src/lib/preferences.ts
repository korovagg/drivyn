// Local UI preferences stored in localStorage: startup scan and ignored updates.

export const AUTO_SCAN_STORAGE_KEY = "drivyn.autoScan";
export const BACKGROUND_CHECKS_STORAGE_KEY = "drivyn.backgroundChecks";
export const IGNORED_UPDATES_STORAGE_KEY = "drivyn.ignoredUpdates";

export interface IgnoredUpdate {
  id: string;
  name: string;
  version: string;
}

export function ignoredKey(id: string, version: string): string {
  return `${id}@${version}`;
}

/** Startup checks are enabled unless the user explicitly turned them off. */
export function normalizeAutoScan(value: string | null | undefined): boolean {
  return value !== "off";
}

export function readAutoScanSetting(): boolean {
  try {
    return normalizeAutoScan(localStorage.getItem(AUTO_SCAN_STORAGE_KEY));
  } catch {
    return true;
  }
}

export function writeAutoScanSetting(enabled: boolean): void {
  try {
    localStorage.setItem(AUTO_SCAN_STORAGE_KEY, enabled ? "on" : "off");
  } catch {
    // Ignore storage errors: the setting still applies for this session.
  }
}

/** Background checks are enabled unless the user explicitly turned them off. */
export function normalizeBackgroundChecks(value: string | null | undefined): boolean {
  return value !== "off";
}

export function readBackgroundChecksSetting(): boolean {
  try {
    return normalizeBackgroundChecks(localStorage.getItem(BACKGROUND_CHECKS_STORAGE_KEY));
  } catch {
    return true;
  }
}

export function writeBackgroundChecksSetting(enabled: boolean): void {
  try {
    localStorage.setItem(BACKGROUND_CHECKS_STORAGE_KEY, enabled ? "on" : "off");
  } catch {
    // Ignore storage errors.
  }
}

/** Parses the ignored-updates list defensively; invalid entries are dropped and duplicates merged. */
export function parseIgnoredUpdates(raw: string | null | undefined): IgnoredUpdate[] {
  if (!raw) {
    return [];
  }
  try {
    const data: unknown = JSON.parse(raw);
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
      if (
        typeof item.id !== "string" ||
        typeof item.name !== "string" ||
        typeof item.version !== "string"
      ) {
        continue;
      }
      const key = ignoredKey(item.id, item.version);
      if (seen.has(key)) {
        continue;
      }
      seen.add(key);
      result.push({ id: item.id, name: item.name, version: item.version });
    }
    return result;
  } catch {
    return [];
  }
}

export function loadIgnoredUpdates(): IgnoredUpdate[] {
  try {
    return parseIgnoredUpdates(localStorage.getItem(IGNORED_UPDATES_STORAGE_KEY));
  } catch {
    return [];
  }
}

export function saveIgnoredUpdates(list: IgnoredUpdate[]): void {
  try {
    localStorage.setItem(IGNORED_UPDATES_STORAGE_KEY, JSON.stringify(list));
  } catch {
    // Ignore storage errors.
  }
}

export function isUpdateIgnored(
  list: IgnoredUpdate[],
  id: string,
  availableVersion: string,
): boolean {
  const key = ignoredKey(id, availableVersion);
  return list.some((entry) => ignoredKey(entry.id, entry.version) === key);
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
