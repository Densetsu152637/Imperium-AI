// Push-to-talk: hold a key (or the mic button) to record, release to transcribe into the
// composer (`voice.transcribe`); Esc cancels. The state machine and the shortcut matching are
// pure so they can be tested; `Recorder` wraps the browser's MediaRecorder.

import { chordFromEvent, matchesChord, parseChord, pttChord, pttEvent, type PttKey } from "../settings/shortcuts.ts";

export type { PttKey };

export type PttState =
  | { phase: "idle" }
  | { phase: "recording"; since: number }
  | { phase: "transcribing" }
  | { phase: "error"; message: string };

export type PttEvent =
  | { type: "press"; at: number }
  | { type: "release"; at: number }
  | { type: "cancel" }
  | { type: "done" }
  | { type: "failed"; message: string }
  | { type: "dismiss" };

/** What the recorder should do after a transition. */
export type PttEffect = "start" | "stop-and-transcribe" | "discard" | null;

/** Recordings shorter than this are taken as a slip and discarded. */
export const MIN_RECORDING_MS = 300;

export function pttStep(state: PttState, event: PttEvent): { state: PttState; effect: PttEffect } {
  switch (event.type) {
    case "press":
      // Pressing again while transcribing does nothing; after an error it starts over.
      if (state.phase === "idle" || state.phase === "error") {
        return { state: { phase: "recording", since: event.at }, effect: "start" };
      }
      return { state, effect: null };
    case "release":
      if (state.phase !== "recording") return { state, effect: null };
      if (event.at - state.since < MIN_RECORDING_MS) return { state: { phase: "idle" }, effect: "discard" };
      return { state: { phase: "transcribing" }, effect: "stop-and-transcribe" };
    case "cancel":
      if (state.phase === "recording") return { state: { phase: "idle" }, effect: "discard" };
      if (state.phase === "error") return { state: { phase: "idle" }, effect: null };
      return { state, effect: null };
    case "done":
      return { state: state.phase === "transcribing" ? { phase: "idle" } : state, effect: null };
    case "failed":
      return { state: { phase: "error", message: event.message }, effect: state.phase === "recording" ? "discard" : null };
    case "dismiss":
      return { state: state.phase === "error" ? { phase: "idle" } : state, effect: null };
  }
}

type KeyLike = Pick<KeyboardEvent, "key" | "code" | "ctrlKey" | "metaKey" | "altKey" | "shiftKey">;

/** Whether a keydown starts push-to-talk under `shortcut` (Ctrl also matches Cmd on macOS). */
export function isPttPress(event: KeyLike, shortcut: PttKey): boolean {
  const chord = pttChord(shortcut);
  return chord !== null && matchesChord(pttEvent(event), chord);
}

/** Whether a keyup ends push-to-talk: letting go of the key or of one of its modifiers. */
export function isPttRelease(event: KeyLike, shortcut: PttKey): boolean {
  const text = pttChord(shortcut);
  const chord = text === null ? null : parseChord(text);
  if (!chord) return false;
  if (chord.mod && (event.key === "Control" || event.key === "Meta")) return true;
  if (chord.alt && event.key === "Alt") return true;
  if (chord.shift && event.key === "Shift") return true;
  // The key alone: a modifier may already be up, so the event's flags are left out.
  const released = chordFromEvent({ ...pttEvent(event), ctrlKey: false, metaKey: false, altKey: false, shiftKey: false, getModifierState: undefined });
  return released !== null && parseChord(released)?.key === chord.key;
}

/** The composer's text with `spoken` inserted at the caret, separated by spaces as needed. */
export function insertTranscript(draft: string, caret: number, spoken: string): { text: string; caret: number } {
  const words = spoken.trim();
  if (!words) return { text: draft, caret };
  const at = Math.max(0, Math.min(caret, draft.length));
  const before = draft.slice(0, at);
  const after = draft.slice(at);
  const lead = before && !/\s$/.test(before) ? " " : "";
  const trail = after && !/^\s/.test(after) ? " " : "";
  const inserted = `${lead}${words}${trail}`;
  return { text: before + inserted + after, caret: at + inserted.length };
}

export function formatElapsed(ms: number): string {
  const seconds = Math.max(0, Math.floor(ms / 1000));
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
}

/** Why the microphone could not be opened, in words. */
export function microphoneError(error: unknown): string {
  const name = error instanceof DOMException ? error.name : "";
  if (name === "NotAllowedError" || name === "SecurityError") {
    return "Microphone access was refused. Allow Imperium to use the microphone in your system's privacy settings.";
  }
  if (name === "NotFoundError") return "No microphone was found.";
  if (name === "NotSupportedError" || name === "NotReadableError") {
    return "This window cannot use a microphone. Check that one is connected and free, or type the message instead.";
  }
  return error instanceof Error ? error.message : String(error);
}

/**
 * What a failed transcription says: the daemon's "not set up" refusal (imperium-core
 * `attachments.rs`) becomes where to turn speech-to-text on, without its configuration keys;
 * anything else keeps its own words.
 */
export function transcribeError(error: unknown): string {
  const text = error instanceof Error ? error.message : String(error);
  if (/speech-to-text is not set up/i.test(text)) {
    return "Speech-to-text is not set up. Turn it on in Settings → Media and voice, then hold the microphone again.";
  }
  return text;
}

/** One recording from the default microphone. */
export class Recorder {
  private recorder: MediaRecorder | null = null;
  private stream: MediaStream | null = null;
  private chunks: Blob[] = [];

  /** Opens the microphone and starts recording; rejects when it cannot. */
  async start(): Promise<void> {
    if (!navigator.mediaDevices?.getUserMedia || typeof MediaRecorder === "undefined") {
      throw new Error("This window cannot record audio.");
    }
    this.stream = await navigator.mediaDevices.getUserMedia({ audio: true });
    const type = ["audio/webm;codecs=opus", "audio/webm", "audio/ogg;codecs=opus", "audio/mp4"].find((candidate) =>
      MediaRecorder.isTypeSupported(candidate),
    );
    this.chunks = [];
    this.recorder = new MediaRecorder(this.stream, type ? { mimeType: type } : undefined);
    this.recorder.ondataavailable = (event) => {
      if (event.data.size > 0) this.chunks.push(event.data);
    };
    this.recorder.start();
  }

  /** Stops recording and returns the audio. */
  stop(): Promise<Blob> {
    const recorder = this.recorder;
    if (!recorder) return Promise.reject(new Error("Nothing is being recorded."));
    return new Promise((resolve) => {
      recorder.onstop = () => {
        const blob = new Blob(this.chunks, { type: recorder.mimeType || "audio/webm" });
        this.release();
        resolve(blob);
      };
      recorder.stop();
    });
  }

  /** Stops recording and throws the audio away. */
  discard(): void {
    if (this.recorder && this.recorder.state !== "inactive") {
      this.recorder.onstop = () => this.release();
      this.recorder.stop();
    } else {
      this.release();
    }
  }

  private release(): void {
    this.stream?.getTracks().forEach((track) => track.stop());
    this.stream = null;
    this.recorder = null;
    this.chunks = [];
  }
}
