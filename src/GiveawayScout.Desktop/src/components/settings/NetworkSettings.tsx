import { useTranslation } from "react-i18next";
import { SettingCard } from "../SettingCard";

interface NetworkSettingsProps {
  hidden: boolean;
  httpTimeoutValue: string;
  httpRetryValue: string;
  httpTimeoutIsValid: boolean;
  httpRetryIsValid: boolean;
  onTimeoutChange: (value: string) => void;
  onRetryChange: (value: string) => void;
}

export function NetworkSettings({
  hidden, httpTimeoutValue, httpRetryValue, httpTimeoutIsValid, httpRetryIsValid, onTimeoutChange, onRetryChange,
}: NetworkSettingsProps) {
  const { t } = useTranslation();
  return (
    <section className="settings-panel" role="tabpanel" id="settings-panel-network"
      aria-labelledby="settings-tab-network" hidden={hidden}>
      <fieldset className="settings-group">
        <legend>{t("network")}</legend>
        <SettingCard controlId="http-timeout" title={t("httpTimeoutSeconds")}
          description={<small id="http-timeout-hint" className={httpTimeoutIsValid ? "setting-hint" : "setting-error"}>
            {t(httpTimeoutIsValid ? "httpTimeoutHint" : "httpTimeoutError")}
          </small>}>
          <input
            aria-invalid={!httpTimeoutIsValid}
            aria-describedby="http-timeout-hint"
            id="http-timeout"
            inputMode="numeric"
            max={120}
            min={5}
            onChange={(event) => onTimeoutChange(event.target.value)}
            type="number"
            value={httpTimeoutValue}
          />
        </SettingCard>
        <SettingCard controlId="http-retries" title={t("httpRetryCount")}
          description={<small id="http-retries-hint" className={httpRetryIsValid ? "setting-hint" : "setting-error"}>
            {t(httpRetryIsValid ? "httpRetryHint" : "httpRetryError")}
          </small>}>
          <input
            aria-invalid={!httpRetryIsValid}
            aria-describedby="http-retries-hint"
            id="http-retries"
            inputMode="numeric"
            max={5}
            min={0}
            onChange={(event) => onRetryChange(event.target.value)}
            type="number"
            value={httpRetryValue}
          />
        </SettingCard>
      </fieldset>
    </section>
  );
}
