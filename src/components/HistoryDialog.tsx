import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";

import { ErrorText } from "./ErrorText";
import { Modal } from "./Modal";
import { asAppError } from "../lib/errors";
import { formatTimestamp } from "../lib/format";
import { usePresence } from "../lib/usePresence";
import { getHistory, type AppError, type HistoryEntry } from "../lib/ipc";

interface HistoryDialogProps {
  open: boolean;
  onClose: () => void;
}

const STATUS_CLASS: Record<HistoryEntry["status"], string> = {
  done: "pill pill-good",
  failed: "pill pill-bad",
  skipped: "pill pill-muted",
  cancelled: "pill pill-muted",
};

/** Local record of installed/attempted updates, newest first. */
export function HistoryDialog({ open, onClose }: HistoryDialogProps) {
  const { t, i18n } = useTranslation();
  const locale = i18n.resolvedLanguage ?? i18n.language ?? "en";
  const [entries, setEntries] = useState<HistoryEntry[] | null>(null);
  const [error, setError] = useState<AppError | null>(null);
  const { mounted, closing } = usePresence(open);

  const refresh = useCallback(async () => {
    try {
      setEntries(await getHistory());
    } catch (caught) {
      setError(asAppError(caught));
      setEntries([]);
    }
  }, []);

  useEffect(() => {
    if (!open) {
      return;
    }
    setError(null);
    setEntries(null);
    void refresh();
  }, [open, refresh]);

  if (!mounted) {
    return null;
  }

  return (
    <Modal
      titleId="history-title"
      title={t("history.title")}
      onClose={onClose}
      closing={closing}
      className="history-modal"
    >
      {error ? (
        <div className="modal-error">
          <ErrorText error={error} showDetail />
        </div>
      ) : null}
      {entries === null ? (
        <div className="muted">{t("history.loading")}</div>
      ) : entries.length === 0 ? (
        <div className="muted">{t("history.empty")}</div>
      ) : (
        <ul className="history-list">
          {entries.map((entry, index) => (
            <li key={`${entry.timestamp}-${entry.itemId}-${index}`} className="history-row">
              <div className="history-main">
                <span className="history-name">{entry.name}</span>
                <span className="history-versions">
                  {entry.fromVersion
                    ? `${entry.fromVersion} → ${entry.toVersion}`
                    : `→ ${entry.toVersion}`}
                </span>
                <span className="history-time">{formatTimestamp(entry.timestamp, locale)}</span>
                {entry.errorCode ? <span className="history-code">{entry.errorCode}</span> : null}
              </div>
              <span className={STATUS_CLASS[entry.status]}>
                {t(`install.phase.${entry.status}`)}
              </span>
            </li>
          ))}
        </ul>
      )}
      <div className="modal-footer">
        <button type="button" className="btn btn-secondary btn-sm" onClick={() => void refresh()}>
          {t("history.refresh")}
        </button>
      </div>
    </Modal>
  );
}
