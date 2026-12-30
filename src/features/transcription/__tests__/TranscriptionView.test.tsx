import {
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import transcriptionFixture from "../../../../contracts/fixtures/transcription-snapshot.json";
import { TranscriptionView } from "../TranscriptionPanel";
import {
  transcriptionSnapshotSchema,
  type TranscriptionSnapshot,
} from "../contracts";

const fixture = transcriptionSnapshotSchema.parse(transcriptionFixture);

/** A fresh install: off, medium selected but not downloaded, nothing running. */
const fresh: TranscriptionSnapshot = {
  ...fixture,
  revision: 1,
  enabled: false,
  selected_model: { ...fixture.selected_model, ready: false },
  models: fixture.models.map((model) => ({ ...model, installed: false })),
  download: null,
  whisper: { ...fixture.whisper, language: "auto" },
  dictionary: [],
  translation: {
    enabled: false,
    target_language: "ko",
    ollama_url: "http://localhost:11434",
    ollama_model: "",
  },
  job: {
    ...fixture.job,
    phase: "idle",
    current_item: null,
    percent: 0,
    queued_count: 0,
    completed_count: 0,
    failed_count: 0,
    last_completed_at: null,
  },
  error: null,
};

/** The server model, with its key and its queue in the given state. */
function onServer(
  key: TranscriptionSnapshot["server_model"]["key"],
  change: Partial<TranscriptionSnapshot> = {},
): TranscriptionSnapshot {
  const { id, label } = fresh.server_model;
  return {
    ...fresh,
    selected_model: { source: "server", id, label, file_display: null, ready: key === "saved" },
    server_model: { ...fresh.server_model, key },
    ...change,
  };
}

const testKey = "a".repeat(24);

function next(
  snapshot: TranscriptionSnapshot,
  change: Partial<TranscriptionSnapshot>,
): TranscriptionSnapshot {
  return { ...snapshot, ...change, revision: snapshot.revision + 1 };
}

function renderView(snapshot: TranscriptionSnapshot = fresh) {
  const actions = {
    getTranscriptionSnapshot: vi.fn().mockResolvedValue(snapshot),
    setTranscriptionEnabled: vi
      .fn()
      .mockImplementation((enabled: boolean) =>
        Promise.resolve(next(snapshot, { enabled })),
      ),
    saveTranscriptionOptions: vi
      .fn()
      .mockImplementation((options) =>
        Promise.resolve(next(snapshot, options)),
      ),
    saveTranslationSettings: vi
      .fn()
      .mockImplementation((translation) =>
        Promise.resolve(next(snapshot, { translation })),
      ),
    saveTranscriptionDictionary: vi
      .fn()
      .mockImplementation(({ enabled, entries }) =>
        Promise.resolve(
          next(snapshot, { dictionary_enabled: enabled, dictionary: entries }),
        ),
      ),
    selectServerModel: vi.fn().mockResolvedValue(snapshot),
    saveServerKey: vi.fn().mockResolvedValue(
      next(snapshot, { server_model: { ...snapshot.server_model, key: "saved" } }),
    ),
    deleteServerKey: vi.fn().mockResolvedValue(
      next(snapshot, { server_model: { ...snapshot.server_model, key: "missing" } }),
    ),
    selectWhisperModel: vi.fn().mockResolvedValue(snapshot),
    chooseCustomWhisperModel: vi.fn().mockResolvedValue(snapshot),
    chooseTranscriptionFolder: vi.fn().mockResolvedValue(snapshot),
    resetTranscriptionFolder: vi.fn().mockResolvedValue(snapshot),
    openTranscriptionFolder: vi.fn().mockResolvedValue(undefined),
    downloadWhisperModel: vi.fn().mockResolvedValue(snapshot),
    cancelWhisperModelDownload: vi.fn().mockResolvedValue(snapshot),
    transcribeNow: vi.fn().mockResolvedValue(snapshot),
    cancelTranscription: vi.fn().mockResolvedValue(snapshot),
  };
  const view = render(<TranscriptionView snapshot={snapshot} actions={actions} />);
  return {
    actions,
    update: (changed: TranscriptionSnapshot) =>
      view.rerender(<TranscriptionView snapshot={changed} actions={actions} />),
    ...view,
  };
}

describe("TranscriptionView", () => {
  it("asks for the download of a selected whisper model", () => {
    const { actions } = renderView();
    expect(
      screen.getByRole("switch", { name: "백업 후 자동 전사" }),
    ).not.toBeChecked();
    expect(
      screen.getByRole("radio", { name: "Medium" }),
    ).toBeChecked();
    expect(screen.getByText(/다운로드 필요$/)).toBeInTheDocument();
    expect(
      screen.getByText("~/Documents/Backup Mic Transcripts"),
    ).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Medium 다운로드" }));
    expect(actions.downloadWhisperModel).toHaveBeenCalledWith("medium");
  });

  it("selects another catalog model", () => {
    const { actions } = renderView();
    expect(
      screen.queryByRole("radio", { name: "Large v3 Turbo" }),
      "sizes nobody asked for stay folded",
    ).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /^다른 모델 \d+개 보기$/ }));
    fireEvent.click(screen.getByRole("radio", { name: "Large v3 Turbo" }));
    expect(actions.selectWhisperModel).toHaveBeenCalledWith("large-v3-turbo");
  });

  it("keeps a chosen model where it was while every model is in view", async () => {
    const { actions } = renderView();
    actions.selectWhisperModel.mockResolvedValueOnce(
      next(fresh, {
        selected_model: { ...fresh.selected_model, id: "small", label: "Small" },
      }),
    );
    fireEvent.click(screen.getByRole("button", { name: /^다른 모델 \d+개 보기$/ }));
    const small = screen.getByRole("radio", { name: "Small" });
    small.focus();
    fireEvent.click(small);
    await waitFor(() => expect(small).toBeChecked());
    await waitFor(() => expect(screen.queryByLabelText("Small 선택 중")).not.toBeInTheDocument());
    expect(small).toBeInTheDocument();
    expect(small).toHaveFocus();
  });

  it("shows only the changed option as saving and keeps focus on it", async () => {
    const { actions } = renderView();
    let finish: (value: TranscriptionSnapshot) => void = () => {};
    actions.saveTranscriptionOptions.mockReturnValueOnce(
      new Promise<TranscriptionSnapshot>((resolve) => {
        finish = resolve;
      }),
    );
    const existing = screen.getByRole("switch", { name: "이전에 백업한 녹음도 전사" });
    existing.focus();
    fireEvent.click(existing);
    expect(screen.getAllByLabelText(/저장 중$/)).toHaveLength(1);
    expect(screen.getByLabelText("이전에 백업한 녹음도 전사 저장 중")).toBeInTheDocument();
    expect(existing).toHaveFocus();
    expect(screen.getByLabelText("언어")).toBeDisabled();

    finish(next(fresh, { include_existing_recordings: true }));
    await waitFor(() => expect(screen.getByLabelText("언어")).toBeEnabled());
    expect(screen.queryByLabelText(/저장 중$/)).not.toBeInTheDocument();
  });

  it("puts the switch back and explains when enabling fails", async () => {
    const { actions } = renderView();
    actions.setTranscriptionEnabled.mockRejectedValueOnce({
      message_code: "setting_save_failed",
    });
    const toggle = screen.getByRole("switch", { name: "백업 후 자동 전사" });
    fireEvent.click(toggle);

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "전사 설정을 저장하지 못했습니다",
    );
    expect(toggle).not.toBeChecked();
  });

  it("saves formats but never lets the last one be turned off", async () => {
    const { actions } = renderView();
    const formats = screen.getByRole("toolbar", { name: "저장 형식" });

    fireEvent.click(within(formats).getByRole("button", { name: /^VTT/ }));
    await waitFor(() =>
      expect(actions.saveTranscriptionOptions).toHaveBeenCalledWith(
        expect.objectContaining({
          formats: { txt: true, srt: true, vtt: true, json: false },
        }),
      ),
    );

    actions.saveTranscriptionOptions.mockClear();
    const single = renderView({
      ...fresh,
      formats: { txt: true, srt: false, vtt: false, json: false },
    });
    const onlyFormats = within(single.container).getByRole("toolbar", {
      name: "저장 형식",
    });
    fireEvent.click(within(onlyFormats).getByRole("button", { name: /^TXT/ }));
    expect(single.actions.saveTranscriptionOptions).not.toHaveBeenCalled();
  });

  it("sends the whole option set when one whisper option changes", async () => {
    const { actions } = renderView();
    fireEvent.change(screen.getByRole("combobox", { name: "언어" }), {
      target: { value: "ko" },
    });
    await waitFor(() =>
      expect(actions.saveTranscriptionOptions).toHaveBeenCalledWith({
        include_existing_recordings: false,
        formats: fresh.formats,
        whisper: { ...fresh.whisper, language: "ko" },
      }),
    );
  });

  it("saves a typed number only when it is in range", async () => {
    const { actions } = renderView();
    fireEvent.click(screen.getByRole("button", { name: "고급 옵션" }));
    const temperature = screen.getByRole("spinbutton", { name: "온도" });

    fireEvent.focus(temperature);
    fireEvent.change(temperature, { target: { value: "3" } });
    fireEvent.blur(temperature);
    expect(actions.saveTranscriptionOptions).not.toHaveBeenCalled();
    expect(temperature).toHaveValue(0);

    fireEvent.focus(temperature);
    fireEvent.change(temperature, { target: { value: "0.4" } });
    fireEvent.blur(temperature);
    await waitFor(() =>
      expect(actions.saveTranscriptionOptions).toHaveBeenCalledWith(
        expect.objectContaining({
          whisper: expect.objectContaining({ temperature: 0.4 }),
        }),
      ),
    );
  });

  it("adds a dictionary word with aliases from the entry editor", async () => {
    const { actions } = renderView();
    expect(
      screen.getByText("아직 등록한 단어가 없습니다."),
    ).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "단어 추가" }));
    fireEvent.change(screen.getByRole("textbox", { name: "정식 표기" }), {
      target: { value: " Backup Mic " },
    });
    fireEvent.change(screen.getByRole("textbox", { name: "별칭" }), {
      target: { value: "백업 마이크, backup mic, backup mike, 백업 마이크" },
    });
    fireEvent.click(screen.getByRole("button", { name: "저장" }));

    await waitFor(() =>
      expect(actions.saveTranscriptionDictionary).toHaveBeenCalledWith({
        enabled: true,
        entries: [
          {
            id: "dictionary-1",
            term: "Backup Mic",
            aliases: ["백업 마이크", "backup mike"],
            enabled: true,
          },
        ],
      }),
    );
    expect(
      await screen.findByRole("button", { name: "Backup Mic 편집" }),
    ).toBeInTheDocument();
  });

  it("edits and deletes dictionary chips", async () => {
    const { actions } = renderView(fixture);
    fireEvent.click(screen.getByRole("button", { name: "Backup Mic 편집" }));
    expect(screen.getByRole("textbox", { name: "별칭" })).toHaveValue(
      "백업 마이크, backup mike",
    );
    fireEvent.click(screen.getByRole("switch", { name: "이 단어 사용" }));
    fireEvent.click(screen.getByRole("button", { name: "저장" }));
    await waitFor(() =>
      expect(actions.saveTranscriptionDictionary).toHaveBeenLastCalledWith({
        enabled: true,
        entries: [
          { ...fixture.dictionary[0], enabled: false },
          fixture.dictionary[1],
        ],
      }),
    );

    fireEvent.click(await screen.findByRole("button", { name: "DJI 삭제" }));
    await waitFor(() =>
      expect(actions.saveTranscriptionDictionary).toHaveBeenLastCalledWith({
        enabled: true,
        entries: [{ ...fixture.dictionary[0], enabled: false }],
      }),
    );
  });

  it("applies the text form and points at the line it cannot read", async () => {
    const { actions } = renderView(fixture);
    fireEvent.click(screen.getByRole("button", { name: "텍스트로 편집" }));
    const text = screen.getByRole("textbox", { name: "사전 텍스트" });
    expect(text).toHaveValue(
      "# 정식 표기 = 별칭, 별칭\nBackup Mic = 백업 마이크, backup mike\nDJI\n",
    );

    fireEvent.change(text, {
      target: { value: "Backup Mic = 백업 마이크\n= orphan alias\n" },
    });
    fireEvent.click(screen.getByRole("button", { name: "적용" }));
    expect(
      within(screen.getByRole("dialog", { name: "사전 텍스트 편집" })).getByRole("alert"),
    ).toHaveTextContent("2번째 줄: 정식 표기가 비어 있습니다");
    expect(actions.saveTranscriptionDictionary).not.toHaveBeenCalled();

    fireEvent.change(text, {
      target: {
        value: "# 메모\nBackup Mic = 백업 마이크\n\nWakeNote = 웨이크 노트\n",
      },
    });
    fireEvent.click(screen.getByRole("button", { name: "적용" }));
    await waitFor(() =>
      expect(actions.saveTranscriptionDictionary).toHaveBeenCalledWith({
        enabled: true,
        entries: [
          { ...fixture.dictionary[0], aliases: ["백업 마이크"] },
          {
            id: "dictionary-2",
            term: "WakeNote",
            aliases: ["웨이크 노트"],
            enabled: true,
          },
        ],
      }),
    );
  });

  it("keeps the editor open with an alert when Rust refuses the dictionary", async () => {
    const { actions } = renderView();
    actions.saveTranscriptionDictionary.mockRejectedValueOnce({
      message_code: "invalid_request",
    });
    fireEvent.click(screen.getByRole("button", { name: "단어 추가" }));
    fireEvent.change(screen.getByRole("textbox", { name: "정식 표기" }), {
      target: { value: "WakeNote" },
    });
    fireEvent.click(screen.getByRole("button", { name: "저장" }));
    const dialog = within(screen.getByRole("dialog", { name: "사전 단어 추가" }));
    expect(await dialog.findByRole("alert")).toHaveTextContent("사전을 저장하지 못했습니다");
    expect(dialog.getByRole("textbox", { name: "정식 표기" })).toHaveValue(
      "WakeNote",
    );
  });

  it("sets up Ollama translation and waits for a model name", async () => {
    const { actions } = renderView();
    expect(
      screen.queryByRole("switch", { name: "영어로 번역" }),
      "whisper's English-only switch is gone",
    ).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("switch", { name: "전사 후 번역" }));
    await waitFor(() =>
      expect(actions.saveTranslationSettings).toHaveBeenCalledWith({
        ...fresh.translation,
        enabled: true,
      }),
    );
    expect(
      await screen.findByText("모델 이름을 넣으면 다음 녹음부터 번역합니다."),
    ).toBeInTheDocument();

    fireEvent.change(screen.getByRole("combobox", { name: "번역 언어" }), {
      target: { value: "en" },
    });
    await waitFor(() =>
      expect(actions.saveTranslationSettings).toHaveBeenLastCalledWith(
        expect.objectContaining({ target_language: "en" }),
      ),
    );
    expect(
      within(screen.getByRole("combobox", { name: "번역 언어" })).queryByRole(
        "option",
        { name: "자동 감지" },
      ),
      "a translation needs a concrete target language",
    ).not.toBeInTheDocument();
  });

  it("saves a trimmed model and refuses an address with credentials", async () => {
    const { actions } = renderView();
    const model = screen.getByRole("textbox", { name: "모델" });
    fireEvent.focus(model);
    fireEvent.change(model, { target: { value: "  qwen2.5:7b " } });
    fireEvent.blur(model);
    await waitFor(() =>
      expect(actions.saveTranslationSettings).toHaveBeenCalledWith({
        ...fresh.translation,
        ollama_model: "qwen2.5:7b",
      }),
    );

    actions.saveTranslationSettings.mockClear();
    const url = screen.getByRole("textbox", { name: "Ollama 주소" });
    fireEvent.focus(url);
    fireEvent.change(url, { target: { value: "http://me:secret@nas:11434" } });
    fireEvent.blur(url);
    expect(actions.saveTranslationSettings).not.toHaveBeenCalled();
    expect(url).toHaveValue("http://localhost:11434");
  });

  it("warns when transcripts would go to another computer", () => {
    renderView({
      ...fresh,
      translation: {
        ...fresh.translation,
        ollama_url: "http://192.168.0.10:11434",
      },
    });
    expect(
      screen.getByText(/다른 컴퓨터의 Ollama 주소입니다/),
    ).toBeInTheDocument();
  });

  it("shows a running download and transcription with their stop buttons", () => {
    const { actions } = renderView(fixture);
    expect(
      screen.getByRole("progressbar", { name: "Large v3 Turbo 다운로드 25%" }),
    ).toBeInTheDocument();
    expect(
      screen.getByText("DJI_20261028_101500_TX01.m4a 전사 중"),
    ).toBeInTheDocument();
    expect(
      screen.getByText(/대기 2개 · 완료 12개 · 실패 1개/),
    ).toBeInTheDocument();
    expect(screen.getByRole("alert")).toHaveTextContent(
      "녹음을 전사용으로 읽지 못했습니다",
    );

    fireEvent.click(screen.getByRole("button", { name: /^다른 모델/ }));
    expect(
      screen.getByRole("button", { name: "Large v3 다운로드" }),
      "one download runs at a time",
    ).toBeDisabled();
    fireEvent.click(
      screen.getByRole("button", { name: "Large v3 Turbo 다운로드 중단" }),
    );
    expect(actions.cancelWhisperModelDownload).toHaveBeenCalledOnce();
    fireEvent.click(screen.getByRole("button", { name: "중단" }));
    expect(actions.cancelTranscription).toHaveBeenCalledOnce();
  });

  it("says it is preparing until the first part of a recording is done", () => {
    renderView({ ...fixture, job: { ...fixture.job, percent: 0 } });
    expect(screen.getByText("준비 중")).toBeInTheDocument();
    expect(screen.queryByText("0%")).not.toBeInTheDocument();
    expect(screen.getByRole("progressbar", { name: "전사 진행률" })).not.toHaveAttribute(
      "aria-valuenow",
    );
  });

  it("opens and changes the output folder through Rust", () => {
    const { actions } = renderView();
    fireEvent.click(
      screen.getByRole("button", { name: "전사 결과 폴더 열기" }),
    );
    expect(actions.openTranscriptionFolder).toHaveBeenCalledWith("output");
    fireEvent.click(screen.getByRole("button", { name: "모델 폴더 변경" }));
    expect(actions.chooseTranscriptionFolder).toHaveBeenCalledWith("models");
  });

  it("says where recordings go and shows only the options of the chosen model", () => {
    const whisper = renderView();
    expect(screen.getByText(/이 Mac의 Whisper로 전사합니다/)).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "Whisper 옵션" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "파일 선택…" })).toBeInTheDocument();
    expect(screen.queryByText("API 키")).not.toBeInTheDocument();
    whisper.unmount();

    renderView(onServer("saved"));
    expect(screen.getByText(/transcribe\.chann\.dev로 보내 전사합니다/)).toBeInTheDocument();
    expect(screen.getByRole("radio", { name: "Cohere Transcribe 2, 기본값" })).toBeChecked();
    expect(screen.queryByRole("heading", { name: "Whisper 옵션" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "파일 선택…" })).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Whisper 모델과 폴더 더 보기" }));
    expect(screen.getByRole("button", { name: "파일 선택…" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "모델 폴더 변경" })).toBeInTheDocument();
  });

  it("selects the server model", () => {
    const { actions } = renderView();
    fireEvent.click(screen.getByRole("radio", { name: "Cohere Transcribe 2, 기본값" }));
    expect(actions.selectServerModel).toHaveBeenCalledOnce();
    expect(actions.selectWhisperModel).not.toHaveBeenCalled();
  });

  it("saves a pasted key, shows that it is checked, and forgets what was typed", async () => {
    const { actions } = renderView(onServer("missing"));
    let finish: (value: TranscriptionSnapshot) => void = () => {};
    actions.saveServerKey.mockReturnValueOnce(
      new Promise<TranscriptionSnapshot>((resolve) => {
        finish = resolve;
      }),
    );
    const input = screen.getByLabelText("API 키");
    expect(input).toHaveAttribute("type", "password");
    expect(screen.getByRole("button", { name: "저장" })).toBeDisabled();

    fireEvent.change(input, { target: { value: ` ${testKey}\n` } });
    fireEvent.click(screen.getByRole("button", { name: "저장" }));
    expect(actions.saveServerKey).toHaveBeenCalledWith(testKey);
    expect(screen.getByRole("button", { name: "확인 중" })).toBeDisabled();

    finish(next(onServer("saved"), {}));
    expect(await screen.findByText("이 Mac의 키체인에 저장되어 있습니다.")).toBeInTheDocument();
    expect(input).not.toBeInTheDocument();
    const replace = await screen.findByRole("button", { name: "API 키 교체" });
    expect(replace).toHaveFocus();
    fireEvent.click(replace);
    expect(screen.getByLabelText("새 API 키")).toHaveValue("");
  });

  it("does not send text that cannot be a key", () => {
    const { actions } = renderView(onServer("missing"));
    const input = screen.getByLabelText("API 키");
    fireEvent.change(input, { target: { value: "too short" } });
    fireEvent.click(screen.getByRole("button", { name: "저장" }));
    expect(screen.getByRole("alert")).toHaveTextContent("API 키 형식이 아닙니다");
    expect(input).toHaveAttribute("aria-invalid", "true");
    expect(actions.saveServerKey).not.toHaveBeenCalled();

    fireEvent.change(input, { target: { value: testKey } });
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("asks for a new key when the server rejected the saved one and keeps a refused entry", async () => {
    const { actions } = renderView(onServer("rejected"));
    expect(screen.getByText(/서버가 키를 거부했습니다/)).toBeInTheDocument();
    actions.saveServerKey.mockRejectedValueOnce({ message_code: "server_key_rejected" });
    const input = screen.getByLabelText("API 키");
    fireEvent.change(input, { target: { value: testKey } });
    fireEvent.click(screen.getByRole("button", { name: "저장" }));

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("API 키를 저장하지 못했습니다");
    expect(alert).not.toHaveTextContent(testKey);
    expect(input).toHaveValue(testKey);
  });

  it("keeps a key being typed in view while the old one is tried again", () => {
    const view = renderView(onServer("rejected"));
    fireEvent.change(screen.getByLabelText("API 키"), { target: { value: testKey } });
    view.update(next(onServer("saved"), {}));
    expect(screen.getByLabelText("API 키")).toHaveValue(testKey);
    fireEvent.click(screen.getByRole("button", { name: "취소" }));
    expect(screen.getByRole("button", { name: "API 키 교체" })).toHaveFocus();
  });

  it("replaces a saved key, or leaves it alone", async () => {
    const { actions } = renderView(onServer("saved"));
    fireEvent.click(screen.getByRole("button", { name: "API 키 교체" }));
    fireEvent.change(screen.getByLabelText("새 API 키"), { target: { value: testKey } });
    actions.saveServerKey.mockRejectedValueOnce({ message_code: "server_key_rejected" });
    fireEvent.click(screen.getByRole("button", { name: "저장" }));
    expect(await screen.findByRole("alert")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "취소" }));
    expect(screen.queryByRole("alert"), "the old key still works").not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "API 키 교체" }));
    expect(screen.getByLabelText("새 API 키")).toHaveValue("");
    fireEvent.change(screen.getByLabelText("새 API 키"), { target: { value: testKey } });
    fireEvent.click(screen.getByRole("button", { name: "저장" }));
    expect(actions.saveServerKey).toHaveBeenCalledWith(testKey);
    expect(await screen.findByRole("button", { name: "API 키 교체" })).toBeInTheDocument();
  });

  it("deletes a key only after asking", async () => {
    const { actions } = renderView(onServer("saved"));
    fireEvent.click(screen.getByRole("button", { name: "API 키 삭제" }));
    expect(screen.getByRole("alertdialog")).toHaveTextContent("전사가 멈춥니다");
    expect(actions.deleteServerKey).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "키 삭제" }));
    expect(actions.deleteServerKey).toHaveBeenCalledOnce();
    const input = await screen.findByLabelText("API 키");
    expect(input).toHaveValue("");
    await waitFor(() => expect(input).toHaveFocus());
  });

  it("says what the queue waits for", () => {
    const job = { ...fresh.job, queued_count: 3 };
    const run = () => screen.getByRole("button", { name: "지금 전사" });
    const noKey = renderView(
      onServer("missing", { enabled: true, job: { ...job, phase: "waiting_for_key" } }),
    );
    expect(screen.getByText("API 키를 저장하면 녹음 3개를 전사합니다")).toBeInTheDocument();
    expect(run(), "the Keychain may be readable by now").toBeEnabled();
    noKey.unmount();

    const idle = renderView(onServer("missing", { enabled: true, job: fresh.job }));
    expect(screen.getByText("API 키를 저장하면 새 녹음을 전사합니다")).toBeInTheDocument();
    idle.unmount();

    const rejected = renderView(
      onServer("rejected", { enabled: true, job: { ...job, phase: "waiting_for_key" } }),
    );
    expect(screen.getByText("새 API 키를 저장하면 녹음 3개를 전사합니다")).toBeInTheDocument();
    expect(run(), "a rejected key can be tried again").toBeEnabled();
    rejected.unmount();

    const asking = renderView(
      onServer("saved", { enabled: true, job: { ...job, phase: "waiting_for_key" } }),
    );
    expect(screen.getByText("API 키를 확인하고 있습니다")).toBeInTheDocument();
    asking.unmount();

    const { actions } = renderView(
      onServer("saved", { enabled: true, job: { ...job, phase: "waiting_for_server" } }),
    );
    expect(screen.getByText("서버를 쓸 수 있게 되면 녹음 3개를 전사합니다")).toBeInTheDocument();
    fireEvent.click(run());
    expect(actions.transcribeNow).toHaveBeenCalledOnce();
  });

  it("detects a language the server does not know, and keeps it for Whisper", () => {
    renderView(onServer("saved", { whisper: { ...fresh.whisper, language: "th" } }));
    const language = screen.getByRole("combobox", { name: "언어" });
    expect(language).toHaveValue("auto");
    expect(language).toHaveAccessibleDescription(/태국어.*자동으로 감지합니다/);
    expect(within(language).getByRole("option", { name: "한국어" })).toBeInTheDocument();
    expect(within(language).queryByRole("option", { name: "태국어" })).not.toBeInTheDocument();
  });

  it("resets the whisper options without the language", async () => {
    const { actions } = renderView({
      ...fresh,
      whisper: { ...fresh.whisper, language: "ko", beam_size: 2 },
    });
    fireEvent.click(screen.getByRole("button", { name: "고급 옵션" }));
    fireEvent.click(screen.getByRole("button", { name: "Whisper 옵션 기본값으로" }));
    await waitFor(() =>
      expect(actions.saveTranscriptionOptions).toHaveBeenCalledWith(
        expect.objectContaining({ whisper: { ...fresh.whisper, language: "ko", beam_size: 5 } }),
      ),
    );
  });
});
