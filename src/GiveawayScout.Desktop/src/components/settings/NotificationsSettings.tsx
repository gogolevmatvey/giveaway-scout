import { Bell } from "lucide-react";
import { useTranslation } from "react-i18next";
import { notificationErrorKey, type AppSettings } from "../../api";

export interface TestNotificationAction {
  pending: boolean;
  sent: boolean;
  failed: boolean;
  error: unknown;
  send: () => void;
}

interface NotificationsSettingsProps {
  hidden: boolean;
  settingsDraft: AppSettings;
  storageReady: boolean;
  saving: boolean;
  testNotification: TestNotificationAction;
  onDraftChange: (changes: Partial<AppSettings>) => void;
}

export function NotificationsSettings({
  hidden, settingsDraft, storageReady, saving, testNotification, onDraftChange,
}: NotificationsSettingsProps) {
  const { t } = useTranslation();
  return (
    <section className="settings-panel" role="tabpanel" id="settings-panel-notifications"
      aria-labelledby="settings-tab-notifications" hidden={hidden}>
      <fieldset className="settings-group">
        <legend>{t("notifications")}</legend>
        <div className="setting-card-block">
        <p className="setting-hint">{t("notificationsHint")}</p>
        <div className="store-notification-options">
        <label className="check-setting">
          <input
            id="notifications-steam"
            checked={settingsDraft.steamNotificationsEnabled}
            onChange={(event) => onDraftChange({ steamNotificationsEnabled: event.target.checked })}
            type="checkbox"
          />
          <span>
            <strong>{t("steamNotifications")}</strong>
          </span>
        </label>
        <label className="check-setting">
          <input
            id="notifications-epicGames"
            checked={settingsDraft.epicGamesNotificationsEnabled}
            onChange={(event) => onDraftChange({ epicGamesNotificationsEnabled: event.target.checked })}
            type="checkbox"
          />
          <span>
            <strong>{t("epicGamesNotifications")}</strong>
          </span>
        </label>
        <label className="check-setting">
          <input
            id="notifications-gog"
            checked={settingsDraft.gogNotificationsEnabled}
            onChange={(event) => onDraftChange({ gogNotificationsEnabled: event.target.checked })}
            type="checkbox"
          />
          <span>
            <strong>{t("gogNotifications")}</strong>
          </span>
        </label>
        </div>
        </div>
        <label className="setting-card check-setting check-setting-details">
          <input
            id="notifications-mobile-games"
            checked={settingsDraft.mobileGamesNotificationsEnabled}
            onChange={(event) => onDraftChange({ mobileGamesNotificationsEnabled: event.target.checked })}
            type="checkbox"
          />
          <span>
            <strong>{t("mobileGamesNotifications")}</strong>
            <small>{t("mobileGamesNotificationsHint")}</small>
          </span>
        </label>
        <label className="setting-card check-setting check-setting-details">
          <input
            id="notifications-dlc"
            checked={settingsDraft.dlcNotificationsEnabled}
            onChange={(event) => onDraftChange({ dlcNotificationsEnabled: event.target.checked })}
            type="checkbox"
          />
          <span>
            <strong>{t("dlcNotifications")}</strong>
            <small>{t("dlcNotificationsHint")}</small>
          </span>
        </label>
        <label className="setting-card check-setting check-setting-details">
          <input
            id="notifications-hidden-adult-gff"
            checked={settingsDraft.gamesForFarmAdultNotificationsEnabled}
            onChange={(event) => onDraftChange({ gamesForFarmAdultNotificationsEnabled: event.target.checked })}
            type="checkbox"
          />
          <span>
            <strong>{t("hiddenAdultNotifications")}</strong>
            <small>{t("hiddenAdultNotificationsHint")}</small>
          </span>
        </label>
        <label className="setting-card check-setting check-setting-details">
          <input
            checked={settingsDraft.notificationSoundEnabled}
            onChange={event => onDraftChange({ notificationSoundEnabled: event.target.checked })}
            type="checkbox"
          />
          <span>
            <strong>{t("notificationSound")}</strong>
            <small>{t("notificationSoundDescription")}</small>
          </span>
        </label>
        <div className="notification-test setting-card-block">
          <button
            className="secondary-button test-notification-button"
            disabled={!storageReady || testNotification.pending || saving}
            onClick={testNotification.send}
            aria-describedby="notification-test-hint"
            type="button"
          >
            <Bell size={16} aria-hidden="true" />
            {testNotification.pending ? t("sendingTestNotification") : t("testNotification")}
          </button>
          <small className="setting-hint" id="notification-test-hint">{t("testNotificationSettingsHint")}</small>
          {testNotification.sent && <p className="monitor-message" role="status">{t("testNotificationSent")}</p>}
          {testNotification.failed && <p className="monitor-message error" role="alert">{t(notificationErrorKey(testNotification.error))}</p>}
        </div>
      </fieldset>
    </section>
  );
}
