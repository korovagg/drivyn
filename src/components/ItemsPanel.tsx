import { useTranslation } from "react-i18next";

import { ItemTable } from "./ItemTable";
import type {
  RowState,
  ScanResult,
  Source,
  UpToDateItem,
  UpdateItem,
} from "../lib/ipc";
import type { Tab } from "./TabsBar";

interface ItemsPanelProps {
  tab: Tab;
  scanning: boolean;
  scan: ScanResult | null;
  scanningSources: Source[];
  normalizedQuery: string;
  visible: UpdateItem[];
  upToDate: UpToDateItem[];
  selected: Set<string>;
  rowStates: Record<string, RowState>;
  busy: boolean;
  upToDateReveal: number;
  onToggle: (id: string) => void;
  onToggleAll: (ids: string[], checked: boolean) => void;
  onOpenDetails: (url: string) => void;
  onIgnore: (item: UpdateItem) => void;
  onRetry: (id: string) => void;
  onClearSearch: () => void;
  onCancelCheck: () => void;
}

/** Content area: scanning state, empty states and the updates table. */
export function ItemsPanel({
  tab,
  scanning,
  scan,
  scanningSources,
  normalizedQuery,
  visible,
  upToDate,
  selected,
  rowStates,
  busy,
  upToDateReveal,
  onToggle,
  onToggleAll,
  onOpenDetails,
  onIgnore,
  onRetry,
  onClearSearch,
  onCancelCheck,
}: ItemsPanelProps) {
  const { t } = useTranslation();
  return (
    <main
      className="content"
      id="items-panel"
      role="tabpanel"
      aria-labelledby={tab === "drivers" ? "tab-drivers" : "tab-software"}
    >
      {scanning && !scan ? (
        <div className="state-card state-card-scanning">
          <div className="spinner" aria-hidden="true" />
          <div className="state-title">{t("status.scanning")}</div>
          <ul className="scanning-list">
            {scanningSources.map((source) => (
              <li key={source}>{t("scan.checkingSource", { source: t(`sources.${source}`) })}</li>
            ))}
          </ul>
          <button type="button" className="btn btn-secondary btn-sm" onClick={onCancelCheck}>
            {t("actions.cancelCheck")}
          </button>
        </div>
      ) : !scan ? (
        <div className="state-card">
          <div className="state-icon" aria-hidden="true">
            ⇩
          </div>
          <div className="state-title">{t("empty.beforeTitle")}</div>
          <p className="state-hint">{t("empty.beforeHint")}</p>
        </div>
      ) : (
        <>
          {scanning ? (
            <div className="scan-strip" role="status" aria-live="polite">
              <span className="spinner spinner-sm" aria-hidden="true" />
              <span className="scan-strip-text">
                {scanningSources.length > 0
                  ? scanningSources
                      .map((source) =>
                        t("scan.checkingSource", { source: t(`sources.${source}`) }),
                      )
                      .join(" · ")
                  : t("status.scanning")}
              </span>
              <button type="button" className="btn btn-secondary btn-sm" onClick={onCancelCheck}>
                {t("actions.cancelCheck")}
              </button>
            </div>
          ) : null}
          {visible.length > 0 || upToDate.length > 0 ? (
            <ItemTable
              items={visible}
              upToDate={upToDate}
              selected={selected}
              rowStates={rowStates}
              busy={busy}
              revealUpToDate={upToDateReveal}
              onToggle={onToggle}
              onToggleAll={onToggleAll}
              onOpenDetails={onOpenDetails}
              onIgnore={onIgnore}
              onRetry={onRetry}
            />
          ) : normalizedQuery ? (
            <div className="state-card">
              <div className="state-icon" aria-hidden="true">
                ⌕
              </div>
              <div className="state-title">{t("search.noResults")}</div>
              <p className="state-hint">{t("search.noResultsHint")}</p>
              <button type="button" className="btn btn-secondary btn-sm" onClick={onClearSearch}>
                {t("search.clear")}
              </button>
            </div>
          ) : (
            <div className="state-card">
              <div className="state-icon state-icon-good" aria-hidden="true">
                ✓
              </div>
              <div className="state-title">
                {tab === "drivers" ? t("empty.driversTitle") : t("empty.softwareTitle")}
              </div>
              <p className="state-hint">
                {tab === "drivers" ? t("empty.driversHint") : t("empty.softwareHint")}
              </p>
            </div>
          )}
        </>
      )}
    </main>
  );
}
