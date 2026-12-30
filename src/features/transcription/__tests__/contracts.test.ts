import { describe, expect, test } from "vitest";
import transcriptionFixture from "../../../../contracts/fixtures/transcription-snapshot.json";
import { saveServerKey } from "../client";
import {
  translationSettingsSchema,
  transcriptionDictionarySchema,
  transcriptionOptionsSchema,
  transcriptionSnapshotSchema,
  whisperOptionsSchema,
} from "../contracts";
import { defaultWhisperOptions } from "../options";

describe("transcription contracts", () => {
  test("accepts the committed Rust snapshot fixture", () => {
    const parsed = transcriptionSnapshotSchema.parse(transcriptionFixture);
    expect(parsed.selected_model.id).toBe("medium");
    expect(parsed.models).toHaveLength(15);
    expect(parsed.whisper.temperature_increment).toBe(0.2);
  });

  test("refuses fields Rust does not send", () => {
    expect(
      transcriptionSnapshotSchema.safeParse({
        ...transcriptionFixture,
        model_path: "x",
      }).success,
    ).toBe(false);
    expect(
      transcriptionSnapshotSchema.safeParse({
        ...transcriptionFixture,
        whisper: { ...transcriptionFixture.whisper, vad: true },
      }).success,
    ).toBe(false);
  });

  test("reads the server model and its queue states", () => {
    const { server_model, job } = transcriptionFixture;
    const { id, label } = server_model;
    for (const phase of ["waiting_for_key", "waiting_for_server"]) {
      expect(
        transcriptionSnapshotSchema.safeParse({
          ...transcriptionFixture,
          selected_model: { source: "server", id, label, file_display: null, ready: true },
          job: { ...job, phase },
        }).success,
      ).toBe(true);
    }
    for (const refused of [{ key: "sk-anything" }, { secret: "x" }]) {
      expect(
        transcriptionSnapshotSchema.safeParse({
          ...transcriptionFixture,
          server_model: { ...server_model, ...refused },
        }).success,
        JSON.stringify(refused),
      ).toBe(false);
    }
  });

  test("reads the models on this Mac and the account, and nothing else about either", () => {
    const { local_models, server_model } = transcriptionFixture;
    const accepts = (change: object) =>
      transcriptionSnapshotSchema.safeParse({ ...transcriptionFixture, ...change }).success;
    for (const source of ["tiny_asr", "cohere"]) {
      expect(
        accepts({
          selected_model: {
            source,
            id: "tiny-asr",
            label: "TinyASR",
            file_display: null,
            ready: true,
          },
        }),
      ).toBe(true);
    }
    expect(accepts({ server_model: { ...server_model, account: null, signing_in: true } })).toBe(
      true,
    );
    expect(accepts({ local_models: [{ ...local_models[0], languages: [] }] })).toBe(false);
    expect(accepts({ local_models: [{ ...local_models[0], file_path: "x" }] })).toBe(false);
    expect(accepts({ server_model: { ...server_model, account: "" } })).toBe(false);
    expect(accepts({ server_model: { ...server_model, sign_in_url: "x" } })).toBe(false);
  });

  test("never sends text that cannot be a key", () => {
    for (const refused of ["", "a".repeat(19), "a".repeat(201), `${"a".repeat(20)}\n`, "a b".repeat(9)]) {
      expect(() => saveServerKey(refused), JSON.stringify(refused)).toThrow("pattern");
    }
  });

  test("mirrors the Rust defaults and ranges for whisper options", () => {
    expect(whisperOptionsSchema.parse(defaultWhisperOptions)).toEqual(
      defaultWhisperOptions,
    );
    for (const refused of [
      { beam_size: 0 },
      { best_of: 9 },
      { temperature: 1.5 },
      { logprob_threshold: 0.5 },
      { threads: 33 },
      { max_segment_length: 1001 },
    ]) {
      expect(
        whisperOptionsSchema.safeParse({ ...defaultWhisperOptions, ...refused })
          .success,
        JSON.stringify(refused),
      ).toBe(false);
    }
  });

  test("mirrors the Rust dictionary limits", () => {
    const entry = {
      id: "dictionary-1",
      term: "WakeNote",
      aliases: [],
      enabled: true,
    };
    expect(
      transcriptionDictionarySchema.safeParse({
        enabled: true,
        entries: [entry],
      }).success,
    ).toBe(true);
    for (const refused of [
      { ...entry, term: " WakeNote" },
      { ...entry, term: "가".repeat(129) },
      {
        ...entry,
        aliases: Array.from({ length: 33 }, (_, index) => `a${index}`),
      },
      { ...entry, aliases: ["tab\tinside"] },
      { ...entry, extra: true },
    ]) {
      expect(
        transcriptionDictionarySchema.safeParse({
          enabled: true,
          entries: [refused],
        }).success,
        JSON.stringify(refused),
      ).toBe(false);
    }
  });

  test("mirrors the Rust translation checks", () => {
    const translation =
      transcriptionSnapshotSchema.parse(transcriptionFixture).translation;
    expect(translationSettingsSchema.safeParse(translation).success).toBe(true);
    for (const refused of [
      { ollama_url: "ftp://localhost" },
      { ollama_url: "http://user:secret@localhost" },
      { ollama_url: "http://local host" },
      { ollama_model: "model; rm" },
      { extra: true },
    ]) {
      expect(
        translationSettingsSchema.safeParse({ ...translation, ...refused })
          .success,
        JSON.stringify(refused),
      ).toBe(false);
    }
  });

  test("never sends options without a transcript format", () => {
    expect(
      transcriptionOptionsSchema.safeParse({
        include_existing_recordings: false,
        formats: { txt: false, srt: false, vtt: false, json: false },
        whisper: defaultWhisperOptions,
      }).success,
    ).toBe(false);
  });

  test("keeps the fixture free from absolute paths and identifiers", () => {
    const serialized = JSON.stringify(transcriptionFixture).toLowerCase();
    for (const forbidden of [
      "/volumes/",
      "/users/",
      "sha256",
      "recording_id",
    ]) {
      expect(serialized).not.toContain(forbidden);
    }
  });
});
