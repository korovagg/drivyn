import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";

import { ErrorText } from "./ErrorText";
import { Modal } from "./Modal";
import { asAppError } from "../lib/errors";
import { formatBackupName, formatBytes } from "../lib/format";
import { usePresence } from "../lib/usePresence";
import {
  listBackupDrivers,
  listDriverBackups,
  openDataFolder,
  restoreDriverBackup,
  type AppError,
  type BackupDriver,
  type BackupInfo,
} from "../lib/ipc";

interface BackupsDialogProps {
  open: boolean;
  /** True while a scan or an install job is running elsewhere in the app. */
  busy: boolean;
  /** Configured number of kept snapshots (shown in the hint). */
  retention: number;
  onClose: () => void;
}

type RestoredNotice =
  | { kind: "snapshot"; name: string }
  | { kind: "driver"; snapshot: string; name: string };

/** Lists driver backup snapshots, expands individual drivers and restores all or one package. */
export function BackupsDialog({ open, busy, retention, onClose }: BackupsDialogProps) {
  const { t, i18n } = useTranslation();
  const locale = i18n.resolvedLanguage ?? i18n.language ?? "en";
  const [backups, setBackups] = useState<BackupInfo[] | null>(null);
  const [error, setError] = useState<AppError | null>(null);
  const [confirming, setConfirming] = useState<string | null>(null);
  const [restoring, setRestoring] = useState<string | null>(null);
  const [restored, setRestored] = useState<RestoredNotice | null>(null);
  const [expanded, setExpanded] = useState<string | null>(null);
  const [drivers, setDrivers] = useState<Record<string, BackupDriver[]>>({});
  const [driversLoading, setDriversLoading] = useState<string | null>(null);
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
    setExpanded(null);
    setDrivers({});
    setDriversLoading(null);
    setBackups(null);
    void refresh();
  }, [open, refresh]);

  if (!mounted) {
    return null;
  }

  const loadDrivers = async (snapshot: string) => {
    if (expanded === snapshot) {
      setExpanded(null);
      return;
    }
    setExpanded(snapshot);
    setConfirming(null);
    if (drivers[snapshot]) {
      return;
    }
    setDriversLoading(snapshot);
    setError(null);
    try {
      const list = await listBackupDrivers(snapshot);
      setDrivers((previous) => ({ ...previous, [snapshot]: list }));
    } catch (caught) {
      setError(asAppError(caught));
      setExpanded(null);
    } finally {
      setDriversLoading((current) => (current === snapshot ? null : current));
    }
  };

  const restoreSnapshot = async (name: string) => {
    setRestoring(`snapshot:${name}`);
    setError(null);
    setRestored(null);
    try {
      await restoreDriverBackup(name, null);
      setRestored({ kind: "snapshot", name });
      setConfirming(null);
    } catch (caught) {
      setError(asAppError(caught));
    } finally {
      setRestoring(null);
    }
  };

  const restoreDriver = async (snapshot: string, driver: BackupDriver) => {
    const key = `driver:${snapshot}:${driver.inf}`;
    setRestoring(key);
    setError(null);
    setRestored(null);
    try {
      await restoreDriverBackup(snapshot, driver.inf);
      setRestored({ kind: "driver", snapshot, name: driver.name });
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
      <p className="modal-hint">{t("backups.hint", { count: retention })}</p>
      {restored ? (
        <div className="modal-note" role="status">
          {restored.kind === "snapshot"
            ? t("backups.restored", { name: formatBackupName(restored.name) })
            : t("backups.restoredDriver", { name: restored.name })}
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
          {backups.map((backup) => {
            const confirmKey = `snapshot:${backup.name}`;
            const isExpanded = expanded === backup.name;
            const snapshotDrivers = drivers[backup.name];
            const loadingDrivers = driversLoading === backup.name;
            return (
              <li key={backup.name} className="backup-item">
                <div className="backup-row">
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
                    <button
                      type="button"
                      className="btn btn-ghost btn-sm"
                      aria-expanded={isExpanded}
                      disabled={restoring !== null || backup.driverCount === 0}
                      onClick={() => void loadDrivers(backup.name)}
                    >
                      {isExpanded ? t("backups.hideDrivers") : t("backups.showDrivers")}
                    </button>
                    {confirming === confirmKey ? (
                      <>
                        <button
                          type="button"
                          className="btn btn-warn btn-sm"
                          disabled={restoreDisabled}
                          onClick={() => void restoreSnapshot(backup.name)}
                        >
                          {restoring === confirmKey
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
                        onClick={() => setConfirming(confirmKey)}
                      >
                        {t("backups.restore")}
                      </button>
                    )}
                  </div>
                </div>
                {isExpanded ? (
                  <div className="backup-drivers">
                    {loadingDrivers ? (
                      <div className="muted">{t("backups.driversLoading")}</div>
                    ) : !snapshotDrivers || snapshotDrivers.length === 0 ? (
                      <div className="muted">{t("backups.driversEmpty")}</div>
                    ) : (
                      <ul className="backup-driver-list">
                        {snapshotDrivers.map((driver) => {
                          const driverKey = `driver:${backup.name}:${driver.inf}`;
                          const meta = [driver.provider, driver.version, driver.date]
                            .filter(Boolean)
                            .join(" · ");
                          return (
                            <li key={driver.inf} className="backup-driver-row">
                              <div className="backup-driver-info">
                                <span className="backup-driver-name">{driver.name}</span>
                                {meta ? (
                                  <span className="backup-driver-meta">{meta}</span>
                                ) : null}
                                <span className="backup-driver-inf">{driver.inf}</span>
                              </div>
                              <div className="backup-actions">
                                {confirming === driverKey ? (
                                  <>
                                    <button
                                      type="button"
                                      className="btn btn-warn btn-sm"
                                      disabled={restoreDisabled}
                                      onClick={() => void restoreDriver(backup.name, driver)}
                                    >
                                      {restoring === driverKey
                                        ? t("backups.restoringDriver")
                                        : t("backups.confirmRestoreDriver")}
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
                                    onClick={() => setConfirming(driverKey)}
                                  >
                                    {t("backups.restoreDriver")}
                                  </button>
                                )}
                              </div>
                            </li>
                          );
                        })}
                      </ul>
                    )}
                  </div>
                ) : null}
              </li>
            );
          })}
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
