// Sorting helpers for the updates table.

export type SortKey = "name" | "installed" | "available";
export type SortDirection = "asc" | "desc";

export interface SortState {
  key: SortKey;
  direction: SortDirection;
}

export interface SortableItem {
  name: string;
  installedVersion: string | null;
  availableVersion: string;
}

/** Numeric-aware version comparison; missing versions sort first in ascending order. */
export function compareVersions(
  left: string | null | undefined,
  right: string | null | undefined,
): number {
  const a = (left ?? "").trim();
  const b = (right ?? "").trim();
  if (a === b) {
    return 0;
  }
  if (!a) {
    return -1;
  }
  if (!b) {
    return 1;
  }
  const partsA = a.match(/\d+/g)?.map(Number);
  const partsB = b.match(/\d+/g)?.map(Number);
  if (partsA && partsB && /^\d/.test(a) && /^\d/.test(b)) {
    const length = Math.max(partsA.length, partsB.length);
    for (let index = 0; index < length; index += 1) {
      const diff = (partsA[index] ?? 0) - (partsB[index] ?? 0);
      if (diff !== 0) {
        return diff;
      }
    }
  }
  return a.localeCompare(b, undefined, { numeric: true, sensitivity: "base" });
}

export function sortItems<T extends SortableItem>(items: T[], sort: SortState | null): T[] {
  if (!sort) {
    return items;
  }
  const direction = sort.direction === "asc" ? 1 : -1;
  return [...items].sort((left, right) => {
    let result = 0;
    if (sort.key === "name") {
      result = left.name.localeCompare(right.name, undefined, {
        numeric: true,
        sensitivity: "base",
      });
    } else if (sort.key === "installed") {
      result = compareVersions(left.installedVersion, right.installedVersion);
    } else {
      result = compareVersions(left.availableVersion, right.availableVersion);
    }
    return result * direction;
  });
}

export function nextSort(current: SortState | null, key: SortKey): SortState {
  if (current?.key === key) {
    return { key, direction: current.direction === "asc" ? "desc" : "asc" };
  }
  return { key, direction: "asc" };
}
