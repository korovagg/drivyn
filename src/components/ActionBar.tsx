import { useTranslation } from "react-i18next";

import type { AppUpdateState } from "../lib/useAppUpdater";

interface ActionBarProps {
  scanExists: boolean;
  itemsCount: number;
  upToDateCount: number;
  selectedCount: number;
  logOpen: boolean;
  onToggleLog: () => void;
  onCopyDiagnostics: () => void;
  jobRunning: boolean;
  jobPaused: boolean;
  jobCancelling: boolean;
  busy: boolean;
  onPauseToggle: () => void;
  onCancelJob: () => void;
  onInstall: () => void;
  appVersion: string;
  onOpenAbout: () => void;
  updateStatus: AppUpdateState["status"];
  updateBusy: boolean;
  onCheckAppUpdates: () => void;
}

export function ActionBar({
  scanExists,
  itemsCount,
  upToDateCount,
  selectedCount,
  logOpen,
  onToggleLog,
  onCopyDiagnostics,
  jobRunning,
  jobPaused,
  jobCancelling,
  busy,
  onPauseToggle,
  onCancelJob,
  onInstall,
  appVersion,
  onOpenAbout,
  updateStatus,
  updateBusy,
  onCheckAppUpdates,
}: ActionBarProps) {
  const { t } = useTranslation();
  return (
    <div className="bottombar">
      <div className="actionbar">
        <div className="actionbar-left">
          <div className="actionbar-info">
            {scanExists ? <span>{t("status.found", { count: itemsCount })}</span> : null}
            {upToDateCount > 0 ? (
              <span>{t("status.upToDate", { count: upToDateCount })}</span>
            ) : null}
            {selectedCount > 0 ? (
              <span className="selected-count" key={selectedCount}>
                {t("status.selected", { count: selectedCount })}
              </span>
            ) : null}
            {jobRunning && jobPaused ? (
              <span className="paused-count">{t("status.paused")}</span>
            ) : null}
          </div>
          <div className="actionbar-links">
            <button
              type="button"
              className="bar-link"
              onClick={onToggleLog}
              aria-expanded={logOpen}
              aria-controls={logOpen ? "log-panel" : undefined}
            >
              <svg
                viewBox="0 0 24 24"
                width="14"
                height="14"
                fill="none"
                stroke="currentColor"
                strokeWidth="2"
                strokeLinecap="round"
                strokeLinejoin="round"
                aria-hidden="true"
              >
                <path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z" />
                <path d="M14 2v6h6" />
                <path d="M8 13h8" />
                <path d="M8 17h5" />
              </svg>
              {t("log.title")}
            </button>
            <button
              type="button"
              className="bar-link"
              onClick={onCopyDiagnostics}
              title={t("log.copyDiagnostics")}
              aria-label={t("log.copyDiagnostics")}
            >
              <svg
                viewBox="0 0 24 24"
                width="14"
                height="14"
                fill="none"
                stroke="currentColor"
                strokeWidth="2"
                strokeLinecap="round"
                strokeLinejoin="round"
                aria-hidden="true"
              >
                <path d="M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.77-3.77a6 6 0 0 1-7.94 7.94l-6.91 6.91a2.12 2.12 0 0 1-3-3l6.91-6.91a6 6 0 0 1 7.94-7.94l-3.76 3.76z" />
              </svg>
              {t("actions.diagnostics")}
            </button>
          </div>
        </div>
        <div className="actionbar-actions">
          {jobRunning ? (
            <>
              <button
                type="button"
                className="btn btn-secondary"
                onClick={onPauseToggle}
                disabled={jobCancelling}
              >
                {jobPaused ? t("actions.resume") : t("actions.pause")}
              </button>
              <button
                type="button"
                className="btn btn-warn"
                onClick={onCancelJob}
                disabled={jobCancelling}
              >
                {t("actions.cancelInstall")}
              </button>
            </>
          ) : (
            <button
              type="button"
              className="btn btn-primary"
              onClick={onInstall}
              disabled={selectedCount === 0 || busy}
            >
              <svg
                viewBox="0 0 24 24"
                width="16"
                height="16"
                fill="none"
                stroke="currentColor"
                strokeWidth="2"
                strokeLinecap="round"
                strokeLinejoin="round"
                aria-hidden="true"
              >
                <path d="M12 3v12" />
                <path d="m7 10 5 5 5-5" />
                <path d="M4 21h16" />
              </svg>
              {selectedCount > 0
                ? t("actions.installCount", { count: selectedCount })
                : t("actions.install")}
            </button>
          )}
        </div>
      </div>

      <footer className="footer">
        <div className="footer-left">
          <span className="footer-version">
            {appVersion ? t("footer.version", { version: appVersion }) : ""}
          </span>
          <button type="button" className="link-btn" onClick={onOpenAbout}>
            {t("footer.about")}
          </button>
        </div>
        <div className="footer-right">
          <button
            type="button"
            className="link-btn"
            onClick={onCheckAppUpdates}
            disabled={updateBusy}
          >
            {updateStatus === "checking"
              ? t("updater.checking")
              : t("footer.checkAppUpdates")}
          </button>
        </div>
      </footer>
    </div>
  );
}
