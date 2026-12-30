import type { TranscriptionSnapshot } from "./contracts";

/**
 * The languages the window offers by name.
 *
 * Rust accepts every whisper.cpp language code, so a stored code that is not listed here is
 * shown as an extra option rather than silently replaced.
 */
export const languageChoices: ReadonlyArray<{ value: string; label: string }> = [
  { value: "auto", label: "자동 감지" },
  { value: "ko", label: "한국어" },
  { value: "en", label: "영어" },
  { value: "ja", label: "일본어" },
  { value: "zh", label: "중국어" },
  { value: "yue", label: "광둥어" },
  { value: "es", label: "스페인어" },
  { value: "fr", label: "프랑스어" },
  { value: "de", label: "독일어" },
  { value: "it", label: "이탈리아어" },
  { value: "pt", label: "포르투갈어" },
  { value: "ru", label: "러시아어" },
  { value: "vi", label: "베트남어" },
  { value: "th", label: "태국어" },
  { value: "id", label: "인도네시아어" },
  { value: "hi", label: "힌디어" },
  { value: "ar", label: "아랍어" },
  { value: "tr", label: "튀르키예어" },
  { value: "nl", label: "네덜란드어" },
  { value: "pl", label: "폴란드어" },
  { value: "uk", label: "우크라이나어" },
  { value: "el", label: "그리스어" },
];

/** The languages the server can be told to expect; it ignores any other. */
export const serverLanguages: ReadonlyArray<string> = [
  "ar", "de", "el", "en", "es", "fr", "it", "ja", "ko", "nl", "pl", "pt", "vi", "zh",
];

/** What the selected model can be told to expect besides detecting it, or null for any language. */
export function modelLanguages(snapshot: TranscriptionSnapshot): ReadonlyArray<string> | null {
  const { source, id } = snapshot.selected_model;
  if (source === "server") return serverLanguages;
  return snapshot.local_models.find((model) => model.id === id)?.languages ?? null;
}

type ModelSource = TranscriptionSnapshot["selected_model"]["source"];

const whisperDetection = "자동 감지는 녹음 앞부분으로 언어를 판단합니다.";
/** How each model tells the language on its own. */
export const languageDetection: Record<ModelSource, string> = {
  server: "자동 감지는 서버가 녹음을 듣고 언어를 판단합니다.",
  tiny_asr: "자동 감지는 녹음을 여러 곳 들어 보고 가장 많이 나온 언어로 판단합니다.",
  cohere: "자동 감지는 모델이 녹음을 들으며 언어를 판단합니다.",
  catalog: whisperDetection,
  custom: whisperDetection,
};

/** How many of the dictionary's canonical terms a model takes, where that is limited. */
const hintLimits: Partial<Record<ModelSource, number>> = { server: 100, tiny_asr: 64, cohere: 0 };

/** What the dictionary does for the selected model. */
export function dictionaryUse({ selected_model: { source } }: TranscriptionSnapshot) {
  const limit = hintLimits[source];
  if (limit === 0) {
    return "별칭은 저장하기 전에 정식 표기로 바꿉니다. 이 모델은 정식 표기를 힌트로 받지 않습니다.";
  }
  const terms = limit ? `정식 표기를 앞에서부터 ${limit}개까지` : "정식 표기를";
  return `${terms} 전사 모델에 힌트로 주고, 별칭은 저장하기 전에 정식 표기로 바꿉니다.`;
}

export const isWhisper = ({ selected_model: { source } }: TranscriptionSnapshot) =>
  source === "catalog" || source === "custom";

/** Translation targets: the same languages, without automatic detection. */
export const translationLanguageChoices = languageChoices.filter(
  (choice) => choice.value !== "auto",
);

export const defaultOllamaUrl = "http://localhost:11434";

/** Whether an Ollama address points at this Mac, so transcripts never leave it. */
export function isLocalOllamaUrl(url: string) {
  try {
    const { hostname } = new URL(url);
    return ["localhost", "127.0.0.1", "[::1]", "::1"].includes(hostname);
  } catch {
    return false;
  }
}

export const samplingChoices = [
  { value: "beam_search", label: "빔 서치" },
  { value: "greedy", label: "그리디" },
] as const;

export const decoderChoices = [1, 2, 3, 4, 5, 6, 7, 8].map((value) => ({
  value,
  label: String(value),
}));

export const threadChoices = [0, 1, 2, 4, 6, 8, 12, 16].map((value) => ({
  value,
  label: value === 0 ? "자동" : `${value}개`,
}));

export const formatChoices = [
  { key: "txt", label: "TXT", description: "줄마다 녹음 시각이 붙은 텍스트" },
  { key: "srt", label: "SRT", description: "시간이 붙은 자막" },
  { key: "vtt", label: "VTT", description: "웹 자막" },
  { key: "json", label: "JSON", description: "구간별 녹음 시각과 텍스트" },
] as const;

/** The whisper.cpp defaults, mirrored from `WhisperOptions::default` in Rust. */
export const defaultWhisperOptions: TranscriptionSnapshot["whisper"] = {
  language: "auto",
  sampling: "beam_search",
  beam_size: 5,
  best_of: 5,
  temperature: 0,
  temperature_increment: 0.2,
  threads: 0,
  use_gpu: true,
  flash_attention: true,
  no_speech_threshold: 0.6,
  entropy_threshold: 2.4,
  logprob_threshold: -1,
  max_segment_length: 0,
  split_on_word: false,
  suppress_blank: true,
  suppress_non_speech: false,
  condition_on_previous_text: false,
};

/** Cohere Transcribe 2 as it runs on this Mac. */
export const cohereModelId = "cohere-transcribe-2-q4";

/** The Whisper model suggested to most people. */
export const suggestedModelId = "medium";

/** A multilingual model about a third the size of the one above, suggested to save memory. */
export const lightModelId = "large-v3-turbo-q5_0";

/** One line describing what the queue is doing. */
export function jobSummary(snapshot: TranscriptionSnapshot) {
  const { job, selected_model, server_model } = snapshot;
  if (!snapshot.enabled) return "전사가 꺼져 있습니다";
  const connected =
    server_model.key === "rejected" ? "서버에 다시 연결하면" : "서버에 연결하면";
  switch (job.phase) {
    case "transcribing":
      return `${job.current_item ?? "녹음"} 전사 중`;
    case "waiting_for_model":
      return `모델이 준비되면 녹음 ${job.queued_count}개를 전사합니다`;
    case "waiting_for_backup":
      return "백업이 끝나면 전사를 이어갑니다";
    case "waiting_for_key":
      // The key was saved or is tried again, and the server has not answered yet.
      if (server_model.key === "saved") return "서버 연결을 확인하고 있습니다";
      return `${connected} 녹음 ${job.queued_count}개를 전사합니다`;
    case "waiting_for_server":
      return `서버를 쓸 수 있게 되면 녹음 ${job.queued_count}개를 전사합니다`;
    case "idle":
      return selected_model.source === "server" && !selected_model.ready
        ? `${connected} 새 녹음을 전사합니다`
        : "새 녹음이 백업되면 전사합니다";
  }
}
