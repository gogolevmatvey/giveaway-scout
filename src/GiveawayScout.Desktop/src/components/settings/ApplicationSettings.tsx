import { useTranslation } from "react-i18next";
import type { AppSettings } from "../../api";
import { formatDateTime } from "../../format-date-time";
import { Select } from "../Select";
import { SettingCard } from "../SettingCard";

// A day above 12 makes the month and day unambiguous in every option.
const exampleDateTime = new Date(2026, 11, 18, 18, 5);

interface ApplicationSettingsProps {
  hidden: boolean;
  isDevelopment: boolean;
  cliAutostartAvailable: boolean;
  settingsDraft: AppSettings;
  onDraftChange: (changes: Partial<AppSettings>) => void;
}

export function ApplicationSettings({
  hidden, isDevelopment, cliAutostartAvailable, settingsDraft, onDraftChange,
}: ApplicationSettingsProps) {
  const { t } = useTranslation();
  const startsGui = settingsDraft.startAtLogin && settingsDraft.autostartTarget === "gui";
  const startsCli = settingsDraft.startAtLogin && settingsDraft.autostartTarget === "cli" && cliAutostartAvailable;
  return (
    <section className="settings-panel" role="tabpanel" id="settings-panel-application"
      aria-labelledby="settings-tab-application" hidden={hidden}>
      <div className="settings-group setting-card-block" role="group" aria-labelledby="language-heading">
        <h3 id="language-heading" className="setting-card-heading">{t("language")}</h3>
        <div className="segmented-control">
          {(["en", "ru"] as const).map((language) => (
            <button
              lang={language}
              aria-pressed={settingsDraft.languageCode === language}
              className={settingsDraft.languageCode === language ? "active" : ""}
              key={language}
              onClick={() =>
                onDraftChange({ languageCode: language })
              }
              type="button"
            >
              {t(`languageName.${language}`)}
            </button>
          ))}
        </div>
      </div>

      <div className="settings-group setting-card-block" role="group" aria-labelledby="date-time-heading">
        <h3 id="date-time-heading" className="setting-card-heading">{t("dateTime")}</h3>
        <div className="date-time-formats">
          <div>
            <label htmlFor="date-format">{t("dateFormat")}</label>
            <Select<AppSettings["dateFormat"]>
              id="date-format"
              label={t("dateFormat")}
              value={settingsDraft.dateFormat}
              onValueChange={dateFormat => onDraftChange({ dateFormat })}
              options={[
                { value: "dmy", label: "18.12.2026" },
                { value: "mdy", label: "12/18/2026" },
                { value: "ymd", label: "2026-12-18" },
              ]}
            />
          </div>
          <div>
            <label htmlFor="time-format">{t("timeFormat")}</label>
            <Select<AppSettings["timeFormat"]>
              id="time-format"
              label={t("timeFormat")}
              value={settingsDraft.timeFormat}
              onValueChange={timeFormat => onDraftChange({ timeFormat })}
              options={[
                { value: "h24", label: "18:05" },
                { value: "h12", label: "6:05 PM" },
              ]}
            />
          </div>
        </div>
        <div className="date-time-example setting-hint">
          <label htmlFor="date-time-preview">{t("dateTimeExample")}</label>
          <output id="date-time-preview" htmlFor="date-format time-format">
            {formatDateTime(exampleDateTime, settingsDraft)}
          </output>
        </div>
      </div>

      <fieldset className="settings-group">
        <legend>{t("systemBehavior")}</legend>
        <label
          className={`setting-card check-setting check-setting-details ${isDevelopment ? "disabled" : ""}`}
        >
          <input
            id="start-at-login"
            checked={startsGui || startsCli}
            disabled={isDevelopment}
            onChange={event => {
              const startAtLogin = event.target.checked;
              // Keep a removed CLI preference until the user explicitly enables startup again.
              onDraftChange(startAtLogin && !cliAutostartAvailable
                ? { startAtLogin, autostartTarget: "gui" }
                : { startAtLogin });
            }}
            type="checkbox"
          />
          <span>
            <strong>{t("startAtLogin")}</strong>
            <small>
              {t(
                isDevelopment
                  ? "startAtLoginDevelopmentDescription"
                  : "startAtLoginDescription",
              )}
            </small>
          </span>
        </label>
        {cliAutostartAvailable && (
          <SettingCard controlId="autostart-target" title={t("autostartTarget")}
            description={<small id="autostart-target-hint" className="setting-hint">{t("autostartTargetHint")}</small>}>
            <Select<"gui" | "cli">
              id="autostart-target"
              label={t("autostartTarget")}
              describedBy="autostart-target-hint"
              disabled={isDevelopment}
              value={settingsDraft.autostartTarget}
              onValueChange={(autostartTarget) => onDraftChange({ autostartTarget })}
              options={[
                { value: "gui", label: t("autostartTargetGui") },
                { value: "cli", label: t("autostartTargetCli") },
              ]}
            />
          </SettingCard>
        )}
        <label className={`setting-card check-setting check-setting-details ${startsGui ? "" : "disabled"}`}>
          <input
            id="start-in-tray"
            checked={settingsDraft.startInTray}
            disabled={!startsGui}
            onChange={(event) => onDraftChange({ startInTray: event.target.checked })}
            type="checkbox"
          />
          <span>
            <strong>{t("startInTray")}</strong>
            <small>{t("startInTrayDescription")}</small>
          </span>
        </label>
        <label className="setting-card check-setting check-setting-details">
          <input
            id="keep-running-in-tray"
            checked={settingsDraft.keepRunningInTray}
            onChange={event => onDraftChange({ keepRunningInTray: event.target.checked })}
            type="checkbox"
          />
          <span>
            <strong>{t("keepRunningInTray")}</strong>
            <small>{t("keepRunningInTrayDescription")}</small>
          </span>
        </label>
      </fieldset>
    </section>
  );
}
