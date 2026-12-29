import { useTranslation } from "react-i18next";

import { DismissButton } from "./DismissButton";
import { ErrorText } from "./ErrorText";
import type { AppError, SafetyReport, SourceError } from "../lib/ipc";
import type { AppUpdateState } from "../lib/useAppUpdater";

interface BannersProps {
  update: AppUpdateState;
  onShowNotes: () => void;
  onInstallUpdate: () => void;
  onDismissUpdate: () => void;
  onOpenReleases: () => void;
  rebootNeeded: boolean;
  rebootError: AppError | null;
  onReboot: () => void;
  busy: boolean;
  safety: SafetyReport | null;
  onDismissSafety: () => void;
  onOpenSystemProtection: () => void;
  scanCancelled: boolean;
  scanError: AppError | null;
  onDismissScanError: () => void;
  jobError: AppError | null;
  onDismissJobError: () => void;
  hardwareError: AppError | null;
  sourceErrors: SourceError[];
}

export function Banners({
  update,
  onShowNotes,
  onInstallUpdate,
  onDismissUpdate,
  onOpenReleases,
  rebootNeeded,
  rebootError,
  onReboot,
  busy,
  safety,
  onDismissSafety,
  onOpenSystemProtection,
  scanCancelled,
  scanError,
  onDismissScanError,
  jobError,
  onDismissJobError,
  hardwareError,
  sourceErrors,
}: BannersProps) {
  const { t } = useTranslation();
  const showUpdateBanner =
    update.status === "available" ||
    update.status === "downloading" ||
    update.status === "installing" ||
    (update.status === "error" && update.manual === true);

  return (
    <div className="banners">
      {showUpdateBanner ? (
        <div
          className={`banner ${update.status === "error" ? "banner-warn" : "banner-info"}`}
          role="status"
        >
          <div className="banner-text">
            {update.status === "available" ? (
              <strong>{t("updater.available", { version: update.version ?? "" })}</strong>
            ) : null}
            {update.status === "downloading" ? (
              <span>
                {typeof update.percent === "number"
                  ? t("updater.downloading", {
                      version: update.version ?? "",
                      percent: update.percent,
                    })
                  : t("updater.downloadingIndeterminate", { version: update.version ?? "" })}
              </span>
            ) : null}
            {update.status === "installing" ? <span>{t("updater.installing")}</span> : null}
            {update.status === "error" ? <span>{t("updater.checkFailed")}</span> : null}
          </div>
          <div className="banner-actions">
            {update.status === "available" ? (
              <>
                {update.notes ? (
                  <button
                    type="button"
                    className="btn btn-secondary btn-sm"
                    onClick={onShowNotes}
                  >
                    {t("updater.whatsNew")}
                  </button>
                ) : null}
                <button
                  type="button"
                  className="btn btn-primary btn-sm"
                  onClick={onInstallUpdate}
                >
                  {t("actions.installAndRestart")}
                </button>
                <button type="button" className="btn btn-ghost btn-sm" onClick={onDismissUpdate}>
                  {t("actions.later")}
                </button>
              </>
            ) : null}
            {update.status === "error" ? (
              <>
                <button type="button" className="btn btn-secondary btn-sm" onClick={onOpenReleases}>
                  {t("actions.openReleases")}
                </button>
                <button type="button" className="btn btn-ghost btn-sm" onClick={onDismissUpdate}>
                  {t("actions.later")}
                </button>
              </>
            ) : null}
            {update.status === "downloading" && typeof update.percent === "number" ? (
              <div className="bar banner-bar">
                <div className="bar-fill" style={{ width: `${update.percent}%` }} />
              </div>
            ) : null}
          </div>
        </div>
      ) : null}

      {rebootNeeded ? (
        <div className="banner banner-warn" role="alert">
          <div className="banner-text">
            <strong>{t("reboot.required")}</strong>
            {rebootError ? (
              <span className="status-error">
                <ErrorText error={rebootError} showDetail />
              </span>
            ) : null}
          </div>
          <div className="banner-actions">
            <button
              type="button"
              className="btn btn-warn btn-sm"
              onClick={onReboot}
              disabled={busy}
            >
              {t("actions.restartNow")}
            </button>
          </div>
        </div>
      ) : null}

      {safety && (safety.backupError || safety.restorePointError) ? (
        <div
          className={`banner ${safety.backupError ? "banner-bad" : "banner-warn"}`}
          role="alert"
        >
          <div className="banner-text">
            {safety.backupError ? (
              <span>
                {t("safety.backupFailed")} <ErrorText error={safety.backupError} showDetail />
              </span>
            ) : (
              <span>{t("safety.backupDone", { path: safety.backupDir ?? "" })}</span>
            )}
            {!safety.backupError ? (
              <>
                <span
                  className={safety.restorePointError ? "safety-warn" : undefined}
                  title={safety.restorePointError?.detail}
                >
                  {safety.restorePointError
                    ? t("safety.restorePointFailed")
                    : t("safety.restorePointDone")}
                </span>
                {safety.restorePointError ? (
                  <span className="safety-help">{t("safety.restorePointFailedHelp")}</span>
                ) : null}
              </>
            ) : null}
          </div>
          <div className="banner-actions">
            {safety.restorePointError && !safety.backupError ? (
              <button
                type="button"
                className="btn btn-secondary btn-sm"
                onClick={onOpenSystemProtection}
              >
                {t("actions.openSystemProtection")}
              </button>
            ) : null}
            <DismissButton onClick={onDismissSafety} />
          </div>
        </div>
      ) : null}

      {scanCancelled ? (
        <div className="banner banner-warn" role="status">
          <div className="banner-text">
            <span>{t("status.scanCancelled")}</span>
          </div>
        </div>
      ) : null}

      {scanError ? (
        <div className="banner banner-bad" role="alert">
          <div className="banner-text">
            <ErrorText error={scanError} showDetail />
          </div>
          <DismissButton onClick={onDismissScanError} />
        </div>
      ) : null}

      {jobError ? (
        <div className="banner banner-bad" role="alert">
          <div className="banner-text">
            <ErrorText error={jobError} showDetail />
          </div>
          <DismissButton onClick={onDismissJobError} />
        </div>
      ) : null}

      {hardwareError ? (
        <div className="banner banner-warn" role="status">
          <div className="banner-text">
            <ErrorText error={hardwareError} showDetail />
          </div>
        </div>
      ) : null}

      {sourceErrors.length > 0 ? (
        <div className="banner banner-warn" role="status">
          <div className="banner-text">
            <strong>{t("scan.sourceErrorsTitle")}</strong>
            <ul className="source-errors">
              {sourceErrors.map((entry) => (
                <li key={entry.source}>
                  <ErrorText
                    error={entry.error}
                    extraParams={{ source: t(`sources.${entry.source}`) }}
                    showDetail
                  />
                </li>
              ))}
            </ul>
          </div>
        </div>
      ) : null}
    </div>
  );
}
