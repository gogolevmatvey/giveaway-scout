import { useLayoutEffect, useRef } from "react";
import { useTranslation } from "react-i18next";

interface InstallUpdateDialogProps {
  version: string;
  canInstall: boolean;
  onCancel: () => void;
  onInstall: () => void;
}

export function InstallUpdateDialog({ version, canInstall, onCancel, onInstall }: InstallUpdateDialogProps) {
  const { t } = useTranslation();
  const dialogRef = useRef<HTMLDialogElement>(null);
  const cancelRef = useRef<HTMLButtonElement>(null);

  useLayoutEffect(() => {
    const dialog = dialogRef.current;
    dialog?.showModal();
    cancelRef.current?.focus();
    return () => dialog?.close();
  }, []);

  const cancel = () => {
    dialogRef.current?.close();
    onCancel();
  };

  return (
    <dialog ref={dialogRef} className="settings-dialog update-confirmation"
      aria-labelledby="update-confirmation-title" aria-describedby="update-confirmation-description"
      onCancel={event => { event.preventDefault(); cancel(); }}>
      <h2 id="update-confirmation-title">{t("installUpdate")}</h2>
      <p id="update-confirmation-description">{t("confirmInstallUpdate", { version })}</p>
      <div className="dialog-actions">
        <button ref={cancelRef} className="secondary-button dialog-button" type="button"
          data-update-install-cancel onClick={cancel}>{t("cancel")}</button>
        <button className="primary-button dialog-button" type="button"
          data-update-install-confirm disabled={!canInstall} onClick={onInstall}>{t("installUpdate")}</button>
      </div>
    </dialog>
  );
}
