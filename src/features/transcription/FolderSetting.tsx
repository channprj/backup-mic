import { FolderRow } from "../backup/SettingsControls";
import type { TranscriptionFolder } from "./contracts";
import type { useTranscriptionPersistence } from "./useTranscriptionPersistence";

/** A transcription folder with its commands wired up. */
export function FolderSetting({
  folder,
  label,
  description,
  display,
  isDefault,
  locked = false,
  persistence,
}: {
  folder: TranscriptionFolder;
  label: string;
  description: string;
  display: string;
  isDefault: boolean;
  /** A model download writes into its folder, so that one cannot change until it ends. */
  locked?: boolean;
  persistence: ReturnType<typeof useTranscriptionPersistence>;
}) {
  const pending = persistence.pending.has(`${folder}_folder`);
  return (
    <FolderRow
      label={label}
      description={description}
      display={display}
      pending={pending}
      locked={pending || locked}
      onOpen={() => void persistence.openFolder(folder)}
      onReset={isDefault ? undefined : () => void persistence.resetFolder(folder)}
      onChoose={() => void persistence.chooseFolder(folder)}
    />
  );
}
