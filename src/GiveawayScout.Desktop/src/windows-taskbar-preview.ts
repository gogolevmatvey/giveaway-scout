import { invoke } from "@tauri-apps/api/core";
import { useEffect, useRef } from "react";
import type { NotificationRecord } from "./api";
import { notificationDetectorNames, notificationOriginName } from "./history";

declare global {
  interface Window { __GIVEAWAY_SCOUT_WINDOWS_TASKBAR_PREVIEW__?: boolean }
}

export function useWindowsTaskbarPreview(firstPage: readonly NotificationRecord[] | undefined) {
  const committedHistory = useRef<string | undefined>(undefined);

  useEffect(() => {
    if (window.__GIVEAWAY_SCOUT_WINDOWS_TASKBAR_PREVIEW__ !== true || !firstPage) return;

    // Compare the displayed fields of the first page. Loading more pages or changing delivery metadata cannot trigger a capture.
    const next = JSON.stringify(firstPage.map(record => [
      record.id,
      record.title,
      record.trackingKey,
      record.store,
      record.kind,
      record.receivedAtUtc,
      record.expiresAtUtc,
      Boolean(record.readAtUtc),
      notificationOriginName(record),
      notificationDetectorNames(record),
    ]));
    const previous = committedHistory.current;
    committedHistory.current = next;
    if (previous !== undefined && previous !== next) {
      void invoke("refresh_taskbar_preview").catch(() => { /* Preview failures cannot interrupt history updates. */ });
    }
  }, [firstPage]);
}
