import { beforeEach, describe, expect, it, vi } from "vitest";
import transcriptionFixture from "../../../../contracts/fixtures/transcription-snapshot.json";

const { invoke } = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ invoke }));

import {
  cancelModelDownload,
  cancelServerSignIn,
  downloadModel,
  selectLocalModel,
  signInToServer,
} from "../client";

describe("transcription client", () => {
  beforeEach(() => {
    invoke.mockReset();
    invoke.mockResolvedValue(transcriptionFixture);
  });

  it("names each command as Rust registers it", async () => {
    await selectLocalModel("tiny-asr");
    expect(invoke).toHaveBeenLastCalledWith("select_local_model", { modelId: "tiny-asr" });
    await downloadModel("cohere-transcribe-2-q4");
    expect(invoke).toHaveBeenLastCalledWith("download_model", {
      modelId: "cohere-transcribe-2-q4",
    });
    await cancelModelDownload();
    expect(invoke).toHaveBeenLastCalledWith("cancel_model_download", undefined);
    await signInToServer();
    expect(invoke).toHaveBeenLastCalledWith("sign_in_to_server", undefined);
    await cancelServerSignIn();
    expect(invoke).toHaveBeenLastCalledWith("cancel_server_sign_in", undefined);
  });
});
