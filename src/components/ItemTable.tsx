import { Fragment, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

import { formatBytes, formatDate } from "../lib/format";
import type { RowState, UpToDateItem, UpdateItem } from "../lib/ipc";
import { nextSort, sortItems, type SortKey, type SortState } from "../lib/sort";
import { ErrorText } from "./ErrorText";

interface ItemTableProps {
  items: UpdateItem[];
  upToDate: UpToDateItem[];
  selected: Set<string>;
  rowStates: Record<string, RowState>;
  busy: boolean;
  onToggle: (id: string) => void;
  onToggleAll: (ids: string[], checked: boolean) => void;
  onOpenDetails: (url: string) => void;
  onIgnore: (item: UpdateItem) => void;
  onRetry: (id: string) => void;
}

function StatusCell({
  state,
  id,
  busy,
  onRetry,
}: {
  state?: RowState;
  id: string;
  busy: boolean;
  onRetry: (id: string) => void;
}) {
  const { t } = useTranslation();
  if (!state || (!state.phase && !state.result)) {
    return <span className="muted">—</span>;
  }
  if (state.result === "done") {
    return <span className="pill pill-good">✓ {t("install.phase.done")}</span>;
  }
  if (state.result === "skipped") {
    return <span className="pill pill-muted">{t("install.phase.skipped")}</span>;
  }
  if (state.result === "failed") {
    return (
      <div className="status-failed">
        <span className="pill pill-bad">✕ {t("install.phase.failed")}</span>
        {state.error ? (
          <span className="status-error">
            <ErrorText error={state.error} showDetail />
          </span>
        ) : null}
        <button
          type="button"
          className="link-btn status-retry"
          disabled={busy}
          onClick={() => onRetry(id)}
        >
          {t("actions.retry")}
        </button>
      </div>
    );
  }
  const phase = state.phase ?? "preparing";
  let label = t(`install.phase.${phase}`);
  if (state.messageCode === "wingetUpdating") {
    label = t("install.wingetUpdating");
  } else if (state.messageCode === "vendorInstallerLaunched") {
    label = t("install.vendorInstallerLaunched", { vendor: state.messageParam ?? "" });
  }
  const percent = typeof state.percent === "number" ? state.percent : null;
  const showBar = phase === "downloading" && percent != null;
  return (
    <div className="status-progress">
      <span className="status-label">
        {label}
        {showBar ? ` · ${percent}%` : ""}
      </span>
      {showBar ? (
        <div
          className="bar"
          role="progressbar"
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={percent ?? 0}
        >
          <div className="bar-fill" style={{ width: `${percent ?? 0}%` }} />
        </div>
      ) : null}
    </div>
  );
}

function SortHeader({
  column,
  label,
  className,
  sort,
  onSort,
}: {
  column: SortKey;
  label: string;
  className?: string;
  sort: SortState | null;
  onSort: (key: SortKey) => void;
}) {
  const { t } = useTranslation();
  const active = sort?.key === column;
  const ariaSort = active ? (sort?.direction === "asc" ? "ascending" : "descending") : "none";
  return (
    <th scope="col" className={className} aria-sort={ariaSort}>
      <button
        type="button"
        className={active ? "th-sort th-sort-active" : "th-sort"}
        aria-label={t("table.sortBy", { column: label })}
        onClick={() => onSort(column)}
      >
        {label}
        <span className="th-sort-mark" aria-hidden="true">
          {active ? (sort?.direction === "asc" ? "▲" : "▼") : "↕"}
        </span>
      </button>
    </th>
  );
}

export function ItemTable({
  items,
  upToDate,
  selected,
  rowStates,
  busy,
  onToggle,
  onToggleAll,
  onOpenDetails,
  onIgnore,
  onRetry,
}: ItemTableProps) {
  const { t, i18n } = useTranslation();
  const locale = i18n.resolvedLanguage ?? i18n.language ?? "en";
  const selectAllRef = useRef<HTMLInputElement>(null);
  const [sort, setSort] = useState<SortState | null>(null);

  const sortedItems = useMemo(() => sortItems(items, sort), [items, sort]);
  const toggleSort = (key: SortKey) => setSort((current) => nextSort(current, key));

  const ids = sortedItems.map((item) => item.id);
  const selectedCount = sortedItems.filter((item) => selected.has(item.id)).length;
  const allSelected = sortedItems.length > 0 && selectedCount === sortedItems.length;
  const someSelected = selectedCount > 0 && !allSelected;

  useEffect(() => {
    if (selectAllRef.current) {
      selectAllRef.current.indeterminate = someSelected;
    }
  }, [someSelected]);

  return (
    <div className="table-wrap">
      <table className="items-table">
        <thead>
          <tr>
            <th scope="col" className="col-check">
              <input
                ref={selectAllRef}
                type="checkbox"
                checked={allSelected}
                disabled={busy || sortedItems.length === 0}
                onChange={(event) => onToggleAll(ids, event.target.checked)}
                aria-label={t("table.selectAll")}
              />
            </th>
            <SortHeader column="name" label={t("table.name")} sort={sort} onSort={toggleSort} />
            <SortHeader
              column="installed"
              label={t("table.installed")}
              className="col-version"
              sort={sort}
              onSort={toggleSort}
            />
            <SortHeader
              column="available"
              label={t("table.available")}
              className="col-version"
              sort={sort}
              onSort={toggleSort}
            />
            <th scope="col" className="col-status">
              {t("table.status")}
            </th>
          </tr>
        </thead>
        <tbody>
          {sortedItems.map((item) => {
            const isSelected = selected.has(item.id);
            const categoryLabel = t(`categories.${item.category}`, { defaultValue: item.category });
            return (
              <tr key={item.id} className={isSelected ? "row row-selected" : "row"}>
                <td className="col-check">
                  <input
                    type="checkbox"
                    checked={isSelected}
                    disabled={busy}
                    onChange={() => onToggle(item.id)}
                    aria-label={t("table.selectItem", { name: item.name })}
                  />
                </td>
                <td className="col-name">
                  <div className="item-name">{item.name}</div>
                  <div className="item-meta">
                    <span className={`badge badge-${item.source}`}>{t(`sources.${item.source}`)}</span>
                    <span className="meta-text">{categoryLabel}</span>
                    {item.sizeBytes != null ? (
                      <span className="meta-text">{formatBytes(item.sizeBytes, locale)}</span>
                    ) : null}
                    {item.detailsUrl ? (
                      <button
                        type="button"
                        className="link-btn"
                        onClick={() => onOpenDetails(item.detailsUrl as string)}
                      >
                        {t("actions.details")}
                      </button>
                    ) : null}
                    <button
                      type="button"
                      className="link-btn"
                      disabled={busy}
                      onClick={() => onIgnore(item)}
                    >
                      {t("actions.ignore")}
                    </button>
                  </div>
                </td>
                <td className="col-version">
                  <span className="version">{item.installedVersion ?? t("table.unknown")}</span>
                </td>
                <td className="col-version">
                  <span className="version version-new">{item.availableVersion}</span>
                  {item.releaseDate ? (
                    <div className="cell-sub">{formatDate(item.releaseDate, locale)}</div>
                  ) : null}
                </td>
                <td className="col-status">
                  <StatusCell
                    state={rowStates[item.id]}
                    id={item.id}
                    busy={busy}
                    onRetry={onRetry}
                  />
                </td>
              </tr>
            );
          })}
        </tbody>
        {upToDate.length > 0 ? (
          <tbody className="tbody-current">
            <tr className="section-row">
              <td colSpan={5}>{t("table.upToDateSection", { count: upToDate.length })}</td>
            </tr>
            {upToDate.map((item, index) => {
              const categoryLabel = t(`categories.${item.category}`, {
                defaultValue: item.category,
              });
              return (
                <Fragment key={`${item.kind}-${item.source}-${item.name}-${index}`}>
                  <tr className="row row-current">
                    <td className="col-check">
                      <input
                        type="checkbox"
                        checked={false}
                        disabled
                        readOnly
                        aria-label={t("table.upToDate")}
                      />
                    </td>
                    <td className="col-name">
                      <div className="item-name">{item.name}</div>
                      <div className="item-meta">
                        <span className={`badge badge-${item.source}`}>
                          {t(`sources.${item.source}`)}
                        </span>
                        <span className="meta-text">{categoryLabel}</span>
                      </div>
                    </td>
                    <td className="col-version">
                      <span className="version">
                        {item.installedVersion ?? t("table.unknown")}
                      </span>
                    </td>
                    <td className="col-version">
                      <span className="version muted">{item.latestVersion ?? "—"}</span>
                    </td>
                    <td className="col-status">
                      <span className="pill pill-good">✓ {t("table.upToDate")}</span>
                    </td>
                  </tr>
                </Fragment>
              );
            })}
          </tbody>
        ) : null}
      </table>
    </div>
  );
}
