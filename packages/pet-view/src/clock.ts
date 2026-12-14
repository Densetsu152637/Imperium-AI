// The frame clock. Pure: every input is a number, so the terminal, the phone and the desktop can
// be checked against the same cases. Keep the cases in test/clock.test.ts identical to
// `frame_at`'s in crates/imperium-pets/tests/term.rs.

import type { PetStateInfo } from "@imperium/protocol";

/** `pet.state` as a client receives it. `now_unix_ms` is the daemon's clock; older daemons omit it. */
export type PetClockState = Pick<PetStateInfo, "durations" | "looping" | "since_unix_ms"> & {
  now_unix_ms?: number | null;
};

export interface FramePosition {
  /** The frame to draw. */
  index: number;
  /** True once a one-shot has shown its last frame for its full duration. A loop with timings never finishes; an animation with no duration is always finished (as in Rust). */
  finished: boolean;
}

/**
 * The frame showing at `nowMs` for an animation that started at `sinceMs`. A loop wraps; a
 * one-shot holds its last frame and reports `finished`. A `nowMs` before `sinceMs` (clock jitter)
 * shows the first frame. Zero-length durations are skipped; an empty or all-zero list is frame 0 and finished.
 */
export function frameAt(durations: readonly number[], looping: boolean, sinceMs: number, nowMs: number): FramePosition {
  const total = durations.reduce((sum, d) => sum + Math.max(0, d), 0);
  if (durations.length === 0 || total <= 0) return { index: 0, finished: true };
  const elapsed = Math.max(0, Math.floor(nowMs - sinceMs));
  if (!looping && elapsed >= total) return { index: durations.length - 1, finished: true };
  const t = looping ? elapsed % total : elapsed;
  let acc = 0;
  for (let i = 0; i < durations.length; i++) {
    acc += Math.max(0, durations[i] ?? 0);
    if (t < acc) return { index: i, finished: false };
  }
  return { index: durations.length - 1, finished: !looping };
}

/**
 * The daemon's clock minus this client's, computed once when a message is received. Undefined when
 * the daemon did not send `now_unix_ms` (an older daemon).
 */
export function clockOffset(state: Pick<PetClockState, "now_unix_ms">, receivedAtMs: number): number | undefined {
  return state.now_unix_ms == null ? undefined : state.now_unix_ms - receivedAtMs;
}

/**
 * The frame for `state` at the local time `localNowMs`. With a daemon clock the animation is
 * evaluated at the daemon's time, so a skewed client still draws the right frame; without one it
 * starts when the message was received.
 */
export function frameForState(state: PetClockState, receivedAtMs: number, localNowMs: number): FramePosition {
  const offset = clockOffset(state, receivedAtMs);
  return offset === undefined
    ? frameAt(state.durations, state.looping, receivedAtMs, localNowMs)
    : frameAt(state.durations, state.looping, state.since_unix_ms, localNowMs + offset);
}

/** The frame to draw under the user's motion preference: reduced motion shows the first frame only. */
export function reducedMotion(prefersReducedMotion: boolean, index: number): number {
  return prefersReducedMotion ? 0 : index;
}
