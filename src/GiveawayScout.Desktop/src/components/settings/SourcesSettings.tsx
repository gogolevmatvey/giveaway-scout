import { useMemo } from "react";
import { useTranslation } from "react-i18next";
import type { AppSettings, GiveawaySource } from "../../api";
import { epicGamesCountryOptions } from "../../epic-games-country";
import { orderedSources } from "../../source-display-order";
import { isIntegerInRange, type SourceIntervalDraft } from "../../settings-draft";
import { Select } from "../Select";
import { SourceOrderEditor } from "./SourceOrderEditor";

export const epicGamesCountryId = "epic-games-country";
export const editSourceOrderId = "edit-source-order";

interface SourcesSettingsProps {
  hidden: boolean;
  fanaticalAvailable: boolean;
  locked: boolean;
  editingOrder: boolean;
  onEditOrder: () => void;
  onFinishOrder: () => void;
  settingsDraft: AppSettings;
  intervalValues: SourceIntervalDraft;
  epicCountryIsValid: boolean;
  onDraftChange: (changes: Partial<AppSettings>) => void;
  onIntervalChange: (source: GiveawaySource, value: string) => void;
}

export function SourcesSettings({
  hidden, locked, editingOrder, onEditOrder, onFinishOrder, fanaticalAvailable,
  settingsDraft, intervalValues, epicCountryIsValid, onDraftChange, onIntervalChange,
}: SourcesSettingsProps) {
  const { t, i18n } = useTranslation();
  const epicCountries = useMemo(() => epicGamesCountryOptions(i18n.language), [i18n.language]);
  return (
    <section className="settings-panel" role="tabpanel" id="settings-panel-sources"
      aria-labelledby="settings-tab-sources" hidden={hidden}>
      <fieldset className="settings-group source-interval-settings">
        <legend>{t("sourcesAndIntervals")}</legend>
        {editingOrder ? (
          <SourceOrderEditor
            order={settingsDraft.sourceDisplayOrder}
            locked={locked}
            onChange={sourceDisplayOrder => onDraftChange({ sourceDisplayOrder })}
            onDone={onFinishOrder}
          />
        ) : (
          <>
            <div className="source-order-toolbar">
              <p className="setting-hint" id="source-interval-range">{t("intervalHint")}</p>
              <button id={editSourceOrderId} className="secondary-button" type="button"
                data-testid="edit-source-order" disabled={locked} onClick={onEditOrder}>{t("sourceOrderEdit")}</button>
            </div>
            {orderedSources(settingsDraft.sourceDisplayOrder).map(({ source, name, settingKey }) => {
              const valid = isIntegerInRange(intervalValues[source], 5, 1_440);
              const unavailable = source === "fanatical" && !fanaticalAvailable;
              return (
                <div className="source-setting setting-card" key={source} data-source-setting={source}>
                  <div className="source-setting-row">
                    <div className="setting-card-copy">
                    <label className="check-setting" htmlFor={`source-enabled-${source}`}>
                      <input id={`source-enabled-${source}`} type="checkbox" checked={!unavailable && settingsDraft[settingKey]}
                        disabled={unavailable} aria-describedby={source === "fanatical" ? "fanatical-hint" : undefined}
                        onChange={event => onDraftChange({ [settingKey]: event.target.checked })} />
                      <span>{name}</span>
                    </label>
                    {source === "fanatical" && <div className="source-setting-note">
                      <span className="setting-hint" id="fanatical-hint">{t(unavailable ? "fanaticalUnavailable" : "fanaticalHint")}</span>
                    </div>}
                    {source === "zeros" && <div className="source-setting-note">
                      <details className="settings-explanation"><summary>{t("connectionDetails")}</summary><p>{t("zerosWarning")}</p></details>
                    </div>}
                    {source === "gamerPower" && <div className="source-setting-note">
                      <a className="setting-hint" href="https://www.gamerpower.com/" target="_blank" rel="noopener noreferrer">
                        {t("gamerPowerAttribution")}
                      </a>
                    </div>}
                    {source === "epicGamesStore" && <div className="source-setting-note epic-country-setting">
                      <label className="setting-hint" htmlFor={epicGamesCountryId}>{t("epicGamesCountry")}</label>
                      <Select id={epicGamesCountryId} label={t("epicGamesCountry")}
                        value={settingsDraft.epicGamesCountry ?? ""}
                        options={[{ value: "", label: t("epicGamesCountryPlaceholder") }, ...epicCountries]}
                        onValueChange={country => onDraftChange({ epicGamesCountry: country || null })}
                        invalid={!epicCountryIsValid}
                        describedBy={!epicCountryIsValid ? "epic-country-required" : undefined} />
                      {!epicCountryIsValid && <p id="epic-country-required" className="setting-error">{t("epicGamesCountryRequired")}</p>}
                    </div>}
                    <small id={`check-interval-${source}-hint`} className="setting-error" hidden={valid}>
                      {t("intervalError")}
                    </small>
                    </div>
                    <div className="source-setting-interval">
                      <input aria-label={t("sourceIntervalLabel", { source: name })}
                      aria-describedby={`source-interval-range${valid ? "" : ` check-interval-${source}-hint`}`}
                      aria-invalid={!valid}
                      disabled={unavailable}
                      id={`check-interval-${source}`}
                      inputMode="numeric"
                      max={1_440}
                      min={5}
                      onChange={(event) => onIntervalChange(source, event.target.value)}
                      type="number"
                      value={intervalValues[source]}
                    />
                      <span aria-hidden="true">{t("minutesUnit")}</span>
                    </div>
                  </div>
                </div>
              );
            })}
          </>
        )}
      </fieldset>
    </section>
  );
}
