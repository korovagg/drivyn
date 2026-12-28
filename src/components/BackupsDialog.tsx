import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";

import { ErrorText } from "./ErrorText";
import { Modal } from "./Modal";
import { asAppError } from "../lib/errors";
import { formatBackupName, formatBytes } from "../lib/format";
import { usePresence } from "../lib/usePresence";
import {
  listDriverBackups,
  openDataFolder,
  restoreDriverBackup,
  type AppError,
  type BackupInfo,
} from "../lib/ipc";

interface BackupsDialogProps {
  open: boolean;
  /** True while a scan or an install job is running elsewhere in the app. */
  busy: boolean;
  onClose: () => void;
}

/** Lists driver backup snapshots and restores one of them with pnputil (with confirmation). */
export function BackupsDialog({ open, busy, onClose }: BackupsDialogProps) {
  const { t, i18n } = useTranslation();
  const locale = i18n.resolvedLanguage ?? i18n.language ?? "en";
  const [backups, setBackups] = useState<BackupInfo[] | null>(null);
  const [error, setError] = useState<AppError | null>(null);
  const [confirming, setConfirming] = useState<string | null>(null);
  const [restoring, setRestoring] = useState<string | null>(null);
  const [restored, setRestored] = useState<string | null>(null);
  const restoreDisabled = busy || restoring !== null;
  const { mounted, closing } = usePresence(open);

  const refresh = useCallback(async () => {
    try {
      setBackups(await listDriverBackups());
    } catch (caught) {
      setError(asAppError(caught));
      setBackups([]);
    }
  }, []);

  useEffect(() => {
    if (!open) {
      return;
    }
    setError(null);
    setRestored(null);
    setConfirming(null);
    setBackups(null);
    void refresh();
  }, [open, refresh]);

  if (!mounted) {
    return null;
  }

  const restore = async (name: string) => {
    setRestoring(name);
    setError(null);
    setRestored(null);
    try {
      await restoreDriverBackup(name);
      setRestored(name);
      setConfirming(null);
    } catch (caught) {
      setError(asAppError(caught));
    } finally {
      setRestoring(null);
    }
  };

  const openFolder = async () => {
    try {
      await openDataFolder("driver-backups");
    } catch (caught) {
      setError(asAppError(caught));
    }
  };

  return (
    <Modal
      titleId="backups-title"
      title={t("backups.title")}
      onClose={onClose}
      closing={closing}
      className="backups-modal"
    >
      <p className="modal-hint">{t("backups.hint")}</p>
      {restored ? (
        <div className="modal-note" role="status">
          {t("backups.restored", { name: formatBackupName(restored) })}
        </div>
      ) : null}
      {error ? (
        <div className="modal-error">
          <ErrorText error={error} showDetail />
        </div>
      ) : null}
      {backups === null ? (
        <div className="muted">{t("backups.loading")}</div>
      ) : backups.length === 0 ? (
        <div className="muted">{t("backups.empty")}</div>
      ) : (
        <ul className="backup-list">
          {backups.map((backup) => (
            <li key={backup.name} className="backup-row">
              <div className="backup-info">
                <span className="backup-name">{formatBackupName(backup.name)}</span>
                <span className="backup-meta">
                  {t("backups.counts", {
                    count: backup.driverCount,
                    size: formatBytes(backup.sizeBytes, locale),
                  })}
                </span>
              </div>
              <div className="backup-actions">
                {confirming === backup.name ? (
                  <>
                    <button
                      type="button"
                      className="btn btn-warn btn-sm"
                      disabled={restoreDisabled}
                      onClick={() => void restore(backup.name)}
                    >
                      {restoring === backup.name
                        ? t("backups.restoring")
                        : t("backups.confirmRestore")}
                    </button>
                    <button
                      type="button"
                      className="btn btn-ghost btn-sm"
                      disabled={restoring !== null}
                      onClick={() => setConfirming(null)}
                    >
                      {t("actions.cancel")}
                    </button>
                  </>
                ) : (
                  <button
                    type="button"
                    className="btn btn-secondary btn-sm"
                    disabled={restoreDisabled}
                    onClick={() => setConfirming(backup.name)}
                  >
                    {t("backups.restore")}
                  </button>
                )}
              </div>
            </li>
          ))}
        </ul>
      )}
      <div className="modal-footer">
        <button type="button" className="btn btn-secondary btn-sm" onClick={() => void refresh()}>
          {t("backups.refresh")}
        </button>
        <button type="button" className="btn btn-secondary btn-sm" onClick={() => void openFolder()}>
          {t("backups.openFolder")}
        </button>
      </div>
    </Modal>
  );
}
