import {
  SettingChoiceRow,
  SettingNote,
  SettingRow,
  SettingsSection,
  TextInputRow,
} from "../backup/SettingsControls";
import { ollamaModelPattern, ollamaUrlPattern, type TranslationSettings } from "./contracts";
import { defaultOllamaUrl, isLocalOllamaUrl, translationLanguageChoices } from "./options";
import type { RowState } from "./useTranscriptionPersistence";

/**
 * Translating finished transcripts with a local Ollama model.
 *
 * Whisper only translates into English, so this offers a target language and a model of the
 * user's choosing instead. Nothing is sent until a model name is entered.
 */
export function TranslationSection({
  translation,
  row,
  onSave,
}: {
  translation: TranslationSettings;
  row: (field: keyof TranslationSettings) => RowState;
  onSave: (change: Partial<TranslationSettings>) => void;
}) {
  return (
    <SettingsSection
      id="translation-title"
      title="번역"
      description={
        <>
          전사가 끝나면 Ollama 모델로 번역해 원본 옆에 <code>이름.언어.txt</code>처럼 저장합니다.
        </>
      }
    >
      <SettingRow
        id="translation-enabled"
        label="전사 후 번역"
        description="Ollama가 실행 중이어야 합니다. 원본 전사는 번역과 상관없이 저장됩니다."
        checked={translation.enabled}
        {...row("enabled")}
        onChange={(enabled) => onSave({ enabled })}
      />
      <SettingChoiceRow
        id="translation-language"
        label="번역 언어"
        description="녹음이 이 언어로 확인되면 번역하지 않고 그대로 저장합니다. Cohere 모델로 전사할 때는 언어를 직접 골라야 확인됩니다."
        value={translation.target_language}
        choices={translationLanguageChoices}
        {...row("target_language")}
        onChange={(target_language) => onSave({ target_language })}
      />
      <TextInputRow
        id="translation-ollama-url"
        label="Ollama 주소"
        description={`기본값은 ${defaultOllamaUrl}입니다.`}
        value={translation.ollama_url}
        placeholder={defaultOllamaUrl}
        {...row("ollama_url")}
        isValid={(url) => url.length <= 512 && ollamaUrlPattern.test(url)}
        onChange={(url) => onSave({ ollama_url: url.replace(/\/+$/u, "") })}
      />
      <TextInputRow
        id="translation-ollama-model"
        label="모델"
        description="Ollama에 받아 둔 모델 이름입니다. 비워 두면 번역하지 않습니다."
        value={translation.ollama_model}
        placeholder="예: qwen2.5:7b"
        {...row("ollama_model")}
        isValid={(model) => model.length <= 128 && ollamaModelPattern.test(model)}
        onChange={(ollama_model) => onSave({ ollama_model })}
      />
      {translation.enabled && !translation.ollama_model ? (
        <SettingNote>모델 이름을 넣으면 다음 녹음부터 번역합니다.</SettingNote>
      ) : null}
      {isLocalOllamaUrl(translation.ollama_url) ? null : (
        <SettingNote tone="warning">
          다른 컴퓨터의 Ollama 주소입니다. 전사한 텍스트가 그 컴퓨터로 전송됩니다.
        </SettingNote>
      )}
    </SettingsSection>
  );
}
