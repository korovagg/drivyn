// Best-effort Windows notifications from the WebView process (e.g. Drivyn app update notice).
// Background scan notifications are sent by Rust (`notify_updates`), which owns dedup state.

import {
  isPermissionGranted,
  requestPermission,
  sendNotification,
} from "@tauri-apps/plugin-notification";

export type NotificationKind = "updates" | "updater";

export async function notify(
  title: string,
  body: string,
  kind: NotificationKind = "updates",
): Promise<void> {
  try {
    let granted = await isPermissionGranted();
    if (!granted) {
      granted = (await requestPermission()) === "granted";
    }
    if (granted) {
      sendNotification({ title, body, extra: { kind } });
    }
  } catch {
    // Notifications are optional: a failure must never break a scan.
  }
}
