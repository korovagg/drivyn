// Locale-aware formatting helpers used by the UI.

const BYTE_UNITS = ["B", "KB", "MB", "GB", "TB"] as const;

/** Formats a byte count using the locale's number format: `1536` → `1.5 KB` (en) / `1,5 KB` (ru). */
export function formatBytes(bytes: number | null | undefined, locale: string): string {
  if (bytes == null || !Number.isFinite(bytes) || bytes < 0) {
    return "—";
  }
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < BYTE_UNITS.length - 1) {
    value /= 1024;
    unit += 1;
  }
  const digits = unit === 0 ? 0 : 2;
  const formatted = new Intl.NumberFormat(locale, { maximumFractionDigits: digits }).format(value);
  return `${formatted} ${BYTE_UNITS[unit]}`;
}

/** Formats an ISO date (`YYYY-MM-DD`) for display; keeps the value untouched when it is not ISO. */
export function formatDate(iso: string | null | undefined, locale: string): string {
  if (!iso) {
    return "—";
  }
  const match = /^(\d{4})-(\d{2})-(\d{2})/.exec(iso);
  if (!match) {
    return iso;
  }
  const date = new Date(Date.UTC(Number(match[1]), Number(match[2]) - 1, Number(match[3])));
  if (Number.isNaN(date.getTime())) {
    return iso;
  }
  try {
    return new Intl.DateTimeFormat(locale, {
      year: "numeric",
      month: "short",
      day: "numeric",
      timeZone: "UTC",
    }).format(date);
  } catch {
    return iso;
  }
}

/** Download percentage (0–100) or `null` when the total size is unknown. */
export function safePercent(done: number, total: number | null | undefined): number | null {
  if (total == null || total <= 0 || !Number.isFinite(done)) {
    return null;
  }
  return Math.min(100, Math.max(0, Math.round((done / total) * 100)));
}
