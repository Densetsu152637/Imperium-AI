// The session composer: the message box with its attachments and push-to-talk.
//
// Files come in by the paperclip button, by pasting, or by dropping them on the composer (in the
// desktop app the window reports dropped paths; in a browser the files themselves are uploaded).
// Each is staged with `session.attach` and shows as a chip until the message is sent or the chip
// removed. Holding the push-to-talk key (Settings → Chat) or the mic button records speech;
// releasing it transcribes into the message box (`voice.transcribe`) without sending, and Esc
// cancels. Typing `@` opens a picker over the session's files (`session.files`): the chosen path goes
// into the message and the file becomes a chip, staged like any attachment but refused by the daemon
// when it is outside the session's folders. A slash command (`/init`, `/code-review`,
// `/security-review`) is not sent as text but asks the daemon to run it (`onCommand`). Typing `/` at
// the start opens a picker over those commands and the session's skills (`session.skills`); a skill
// (`/<skill> [arguments]`) is sent as an ordinary message, which the daemon expands, and always
// queued, since it starts a turn of its own.

import { Notice } from "@imperium/ui";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { ArrowUp, ListPlus, Mic, Paperclip, X } from "lucide-react";
import { useCallback, useEffect, useId, useRef, useState } from "react";

import type {
  BuiltinCommand,
  Attachment,
  SendMode,
  SessionAttachResult,
  SessionFile,
  SessionFilesResult,
  SessionSkill,
  SessionSkillsResult,
  VoiceTranscribeResult,
} from "@imperium/protocol";

import { attachToSession } from "../daemon/userCall";
import {
  addMention,
  addUploading,
  baseName,
  canSend as canSendAttachments,
  markFailed,
  markReady,
  pastedName,
  readBase64,
  readyAttachments,
  removeChip,
  thumbnail,
} from "../sessions/attachments";
import { ComposerChips } from "../components/AttachmentChips";
import { CommentList } from "../components/CommentList";
import { composeWithComments, type ReviewComment } from "../sessions/comments";
import { MentionPicker, mentionOptionId } from "../components/MentionPicker";
import { SlashPicker, slashOptionId } from "../components/SlashPicker";
import { IconButton } from "../components/IconButton";
import type { DaemonClient } from "@imperium/client";
import { insideTauri } from "../daemon/connection";
import { useSettings } from "../settings/settings";
import { kept } from "../sessions/keptDrafts";
import { useKept } from "../sessions/useKept";
import { activeMention, composeMessage, insertMention, mentionToken, syncMentions, withoutMention } from "../sessions/mentions";
import {
  activeSlash,
  builtinOf,
  insertSlash,
  parseSlash,
  skillInvocation,
  slashOptions,
  type SlashOption,
} from "../sessions/slash";
import {
  Recorder,
  formatElapsed,
  insertTranscript,
  isPttPress,
  isPttRelease,
  microphoneError,
  pttStep,
  transcribeError,
  type PttEvent,
  type PttState,
} from "../sessions/voice";
import {
  canSend as canSendComposer,
  failedDraftsKey,
  isEmptyDraft,
  NO_CHIPS,
  NO_FAILED_DRAFTS,
  restoreFailedDraft,
  retainFailedDraft,
  sendKeyLabel,
  shouldClearDraft,
} from "./composerSend";
import { sequence } from "../shared/cell.ts";

/** The most a browser uploads in one `session.attach` (the daemon connection takes about 16 MiB per message). */
const UPLOAD_LIMIT = 12 * 1024 * 1024;

type Props = {
  sessionId: string;
  /** Whose unsent message this box holds; the session's by default. */
  draftKey?: string;
  busy: boolean;
  hidden: boolean;
  client: DaemonClient | null;
  placeholder: string;
  /** Sends the message; a promise settling `false` says it failed (pending comments then stay). */
  onSend: (text: string, mode: SendMode, attachments: Attachment[]) => void | Promise<boolean | void>;
  /** The session's pending comments on the assistant's replies, listed above the message box and sent with it. */
  comments?: readonly ReviewComment[];
  onRemoveComment?: (id: number) => void;
  /** The comments a send carried went through: drop them. */
  onCommentsSent?: (ids: number[]) => void;
  /** A slash command, with what followed it; without it (a subagent's view) it is an ordinary message. */
  onCommand?: (command: BuiltinCommand, args: string) => Promise<boolean>;
  /** Text to put in the message box (a message branched from, to edit); `nonce` repeats it. */
  prefill?: { text: string; nonce: number } | null;
  /** The daemon is unreachable: Send is disabled and says why. */
  offline?: boolean;
};

const nextKey = sequence();
const chipKey = () => `chip-${nextKey()}`;

const message = (error: unknown) => (error instanceof Error ? error.message : String(error));

/** Matches the picker asks for at a time. */
const MENTION_LIMIT = 8;

export function Composer({
  sessionId,
  draftKey = sessionId,
  busy,
  hidden,
  client,
  placeholder,
  onSend,
  comments = [],
  onRemoveComment,
  onCommentsSent,
  onCommand,
  prefill = null,
  offline = false,
}: Props) {
  const settings = useSettings();
  const [draft, setDraft] = useKept(draftKey, "");
  const [chips, setChips] = useKept(`${draftKey}:chips`, NO_CHIPS);
  const [failedDrafts] = useKept(failedDraftsKey(draftKey), NO_FAILED_DRAFTS);
  const [dragging, setDragging] = useState(false);
  const [ptt, setPtt] = useState<PttState>({ phase: "idle" });
  const [now, setNow] = useState(Date.now());
  const [caret, setCaret] = useState(0);
  const [found, setFound] = useState<{ files: SessionFile[]; truncated: boolean }>({ files: [], truncated: false });
  const [picked, setPicked] = useState(0);
  // The `@` Esc closed the picker for, so typing on does not reopen it.
  const [dismissed, setDismissed] = useState<number | null>(null);
  const pickerId = useId();
  const pttRef = useRef(ptt);
  const recorder = useRef(new Recorder());
  const starting = useRef<Promise<void> | null>(null);
  const field = useRef<HTMLTextAreaElement>(null);
  const root = useRef<HTMLDivElement>(null);
  const picker = useRef<HTMLInputElement>(null);

  // The session's skills, for `/`: fetched when a message first starts with `/`.
  const [skills, setSkills] = useState<SessionSkill[] | null>(null);
  const [slashPicked, setSlashPicked] = useState(0);
  // Esc closed the `/` picker; it opens again once the message no longer starts with a name.
  const [slashDismissed, setSlashDismissed] = useState(false);

  // Where a recording's text goes: the message box it was started in.
  const recordInto = useRef(setDraft);

  // Each session has its own unsent message (useKept); what was looked up for one is dropped.
  useEffect(() => {
    setFound({ files: [], truncated: false });
    setSkills(null);
  }, [sessionId]);

  // ---- @ mentions ----

  const mention = activeMention(draft, caret);
  const query = mention?.query ?? null;
  useEffect(() => {
    if (query === null || !client) {
      setFound({ files: [], truncated: false });
      setDismissed(null);
      return;
    }
    let current = true;
    const timer = window.setTimeout(() => {
      client
        .call<SessionFilesResult>("session.files", { session_id: sessionId, query, limit: MENTION_LIMIT })
        .then((result) => {
          if (!current) return;
          setFound({ files: result.files, truncated: result.truncated });
          setPicked(0);
        })
        .catch(() => current && setFound({ files: [], truncated: false }));
    }, 80);
    return () => {
      current = false;
      window.clearTimeout(timer);
    };
  }, [client, sessionId, query]);
  const pickerOpen = mention !== null && dismissed !== mention.start && found.files.length > 0;

  // ---- / commands and skills ----

  const slashQuery = activeSlash(draft, caret);
  const slashWanted = slashQuery !== null;
  useEffect(() => {
    if (!slashWanted) {
      setSlashDismissed(false);
      return;
    }
    if (skills !== null || !client) return;
    let current = true;
    client
      .call<SessionSkillsResult>("session.skills", { session_id: sessionId })
      .then((result) => current && setSkills(result.skills))
      // An older daemon has no `session.skills`: only the built-in commands are offered.
      .catch(() => current && setSkills([]));
    return () => {
      current = false;
    };
  }, [client, sessionId, slashWanted, skills]);
  const slashChoices = slashQuery === null ? [] : slashOptions(slashQuery, skills ?? []);
  const slashOpen = !pickerOpen && !slashDismissed && slashChoices.length > 0;
  useEffect(() => setSlashPicked(0), [slashQuery]);

  const chooseSlash = (option: SlashOption) => {
    const next = insertSlash(draft, option);
    setDraft(next.text);
    setCaret(next.caret);
    requestAnimationFrame(() => {
      field.current?.focus();
      field.current?.setSelectionRange(next.caret, next.caret);
    });
  };

  const chooseMention = (file: SessionFile) => {
    if (!mention) return;
    const token = mentionToken(file.relative);
    const next = insertMention(draft, mention, file.relative);
    setDraft(next.text);
    setCaret(next.caret);
    requestAnimationFrame(() => {
      field.current?.focus();
      field.current?.setSelectionRange(next.caret, next.caret);
    });
    if (chips.some((chip) => chip.mention === token)) return;
    const key = chipKey();
    setChips((all) => addMention(all, key, token, file.relative, file.directory ? file.path : undefined));
    if (!file.directory) void stage(key, { name: baseName(file.path), path: file.path, mention: true });
  };

  // Deleting a mention's token from the message drops its chip.
  useEffect(() => {
    setChips((all) => {
      const kept = syncMentions(all, draft);
      return kept.length === all.length ? all : kept;
    });
  }, [draft]);

  // A message branched from comes back for editing.
  useEffect(() => {
    // Applied once: coming back to the session must not overwrite the edited message.
    if (!prefill || kept.read(`${draftKey}:prefill`, 0) === prefill.nonce) return;
    kept.write(`${draftKey}:prefill`, prefill.nonce, 0);
    setDraft(prefill.text);
    requestAnimationFrame(() => field.current?.focus());
  }, [prefill?.nonce]);

  // ---- Attachments ----

  const stage = useCallback(
    async (key: string, params: { name: string; path?: string; data?: string; mention?: boolean }, preview?: string) => {
      if (!client) {
        setChips((all) => markFailed(all, key, "Not connected to the daemon"));
        return;
      }
      try {
        const result = await attachToSession<SessionAttachResult>(client, { session_id: sessionId, ...params });
        const drawn = preview ?? (result.image_data ? await thumbnail(result.image_data) : undefined);
        setChips((all) => markReady(all, key, result, drawn));
      } catch (error) {
        setChips((all) => markFailed(all, key, message(error)));
      }
    },
    [client, sessionId, setChips],
  );

  const attachFiles = useCallback(
    (files: File[]) => {
      files.forEach((file, index) => {
        const key = chipKey();
        const name = file.name && file.name !== "image.png" ? file.name : pastedName(file.type || "image/png", index);
        setChips((all) => addUploading(all, key, name));
        if (file.size > UPLOAD_LIMIT) {
          setChips((all) =>
            markFailed(all, key, "Too large to upload from here (12 MB); put it in one of the session's folders and drop it from there."),
          );
          return;
        }
        void (async () => {
          const preview = file.type.startsWith("image/") ? await thumbnail(file) : undefined;
          try {
            const data = await readBase64(file);
            await stage(key, { name, data }, preview);
          } catch (error) {
            setChips((all) => markFailed(all, key, message(error)));
          }
        })();
      });
    },
    [stage, setChips],
  );

  const attachPaths = useCallback(
    (paths: string[]) => {
      for (const path of paths) {
        const key = chipKey();
        setChips((all) => addUploading(all, key, baseName(path)));
        void stage(key, { name: baseName(path), path });
      }
    },
    [stage, setChips],
  );

  const choose = async () => {
    if (insideTauri()) {
      const { open } = await import("@tauri-apps/plugin-dialog");
      const chosen = await open({ multiple: true, directory: false, title: "Attach files" });
      if (chosen) attachPaths(Array.isArray(chosen) ? chosen : [chosen]);
    } else {
      picker.current?.click();
    }
  };

  // In the desktop app the window reports drops with their paths (the page gets no files).
  useEffect(() => {
    if (!insideTauri() || hidden) return;
    let unlisten: (() => void) | undefined;
    let cancelled = false;
    const inside = (position: { x: number; y: number }) => {
      const box = root.current?.getBoundingClientRect();
      if (!box) return false;
      const x = position.x / window.devicePixelRatio;
      const y = position.y / window.devicePixelRatio;
      return x >= box.left && x <= box.right && y >= box.top && y <= box.bottom;
    };
    void getCurrentWebview()
      .onDragDropEvent(({ payload }) => {
        if (payload.type === "over") setDragging(inside(payload.position));
        else if (payload.type === "drop") {
          setDragging(false);
          if (inside(payload.position)) attachPaths(payload.paths);
        } else if (payload.type === "leave") setDragging(false);
      })
      .then((stop) => {
        if (cancelled) stop();
        else unlisten = stop;
      });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [attachPaths, hidden]);

  // ---- Push-to-talk ----

  const transcribe = useCallback(async () => {
    try {
      await starting.current;
      const audio = await recorder.current.stop();
      if (!client) throw new Error("Not connected to the daemon");
      const result = await client.call<VoiceTranscribeResult>("voice.transcribe", {
        audio: await readBase64(audio),
        mime: audio.type || "audio/webm",
      });
      const caret = field.current?.selectionStart ?? Number.MAX_SAFE_INTEGER;
      recordInto.current((current) => {
        const next = insertTranscript(current, caret, result.text);
        requestAnimationFrame(() => {
          field.current?.focus();
          field.current?.setSelectionRange(next.caret, next.caret);
        });
        return next.text;
      });
      dispatch({ type: "done" });
    } catch (error) {
      dispatch({ type: "failed", message: transcribeError(error) });
    }
    // `dispatch` (declared below) reads only refs, so this need not change with it.
  }, [client]);

  const dispatch = useCallback(
    (event: PttEvent) => {
      const { state, effect } = pttStep(pttRef.current, event);
      pttRef.current = state;
      setPtt(state);
      if (effect === "start") {
        recordInto.current = setDraft;
        starting.current = recorder.current.start().catch((error) => {
          recorder.current.discard();
          dispatch({ type: "failed", message: microphoneError(error) });
        });
      } else if (effect === "stop-and-transcribe") {
        void transcribe();
      } else if (effect === "discard") {
        void Promise.resolve(starting.current).then(() => recorder.current.discard());
      }
    },
    [transcribe, setDraft],
  );

  // The key works while focus is in this composer's session panel.
  useEffect(() => {
    if (hidden) return;
    const shortcut = settings.pushToTalkKey;
    const ours = () => {
      const panel = root.current?.closest(".session");
      return !!panel && panel.contains(document.activeElement);
    };
    const down = (event: KeyboardEvent) => {
      if (event.key === "Escape" && (pttRef.current.phase === "recording" || pttRef.current.phase === "error")) {
        event.preventDefault();
        event.stopPropagation();
        dispatch({ type: "cancel" });
        return;
      }
      if (!isPttPress(event, shortcut) || !ours()) return;
      event.preventDefault();
      if (!event.repeat) dispatch({ type: "press", at: Date.now() });
    };
    const up = (event: KeyboardEvent) => {
      if (pttRef.current.phase === "recording" && isPttRelease(event, shortcut)) {
        event.preventDefault();
        dispatch({ type: "release", at: Date.now() });
      }
    };
    window.addEventListener("keydown", down, true);
    window.addEventListener("keyup", up, true);
    return () => {
      window.removeEventListener("keydown", down, true);
      window.removeEventListener("keyup", up, true);
    };
  }, [dispatch, hidden, settings.pushToTalkKey]);

  // The elapsed time ticks while recording.
  useEffect(() => {
    if (ptt.phase !== "recording") return;
    const timer = window.setInterval(() => setNow(Date.now()), 250);
    return () => window.clearInterval(timer);
  }, [ptt.phase]);

  // Leaving the session (or closing the panel) stops any recording.
  useEffect(() => {
    const current = recorder.current;
    return () => current.discard();
  }, []);

  // ---- Sending ----

  // Comments alone make a message, once nothing is still uploading.
  const ready = canSendAttachments(draft, chips) || (comments.length > 0 && !chips.some((chip) => chip.state === "uploading"));
  // While the agent works the composer stays open and sending always queues the message for
  // after the turn; a queued message's Steer button moves it into the running turn. The one
  // shortcut that steers directly is Ctrl+Shift+Enter.
  const send = (mode: SendMode = "queue") => {
    if (!canSendComposer(ready, offline)) return;
    const slash = chips.length === 0 && comments.length === 0 ? parseSlash(draft) : null;
    const sent = { text: draft, chips };
    const result = slash && onCommand
      ? onCommand(builtinOf(slash.command), slash.rest)
      : sendMessage(mode);
    setDraft("");
    setChips([]);
    const retain = () => retainFailedDraft(kept, draftKey, sent);
    void Promise.resolve(result).then((ok) => {
      if (!shouldClearDraft(ok)) retain();
    }, retain);
  };

  const sendMessage = (mode: SendMode) => {
    // A skill starts a turn of its own, so it is queued even when asked to steer.
    const invokes = comments.length === 0 && skillInvocation(draft, skills ?? []) !== null;
    const text = composeWithComments(comments, composeMessage(draft, chips));
    const result = onSend(text, invokes ? "queue" : mode, readyAttachments(chips));
    // The comments leave with the message once it went through; a failed send keeps them.
    if (comments.length > 0) {
      const ids = comments.map((comment) => comment.id);
      void Promise.resolve(result).then((ok) => {
        if (ok !== false) onCommentsSent?.(ids);
      }, () => undefined);
    }
    return result;
  };

  const canRestore = isEmptyDraft({ text: draft, chips });
  const recording = ptt.phase === "recording";
  return (
    <div
      ref={root}
      className={`composer-area${dragging ? " dragging" : ""}`}
      hidden={hidden}
      onDragOver={(event) => {
        if (!event.dataTransfer.types.includes("Files")) return;
        event.preventDefault();
        setDragging(true);
      }}
      onDragLeave={(event) => {
        if (!event.currentTarget.contains(event.relatedTarget as Node | null)) setDragging(false);
      }}
      onDrop={(event) => {
        if (event.dataTransfer.files.length === 0) return;
        event.preventDefault();
        setDragging(false);
        attachFiles([...event.dataTransfer.files]);
      }}
    >
      {ptt.phase !== "idle" && (
        <div className={`ptt-status ${ptt.phase}`} role="status">
          {ptt.phase === "recording" && (
            <>
              <span className="ptt-dot" aria-hidden="true" /> Recording {formatElapsed(now - ptt.since)} · release to
              transcribe, Esc to cancel
            </>
          )}
          {ptt.phase === "transcribing" && "Transcribing…"}
          {ptt.phase === "error" && (
            <>
              <span>{ptt.message}</span>
              <IconButton icon={X} label="Dismiss" size="sm" onClick={() => dispatch({ type: "dismiss" })} />
            </>
          )}
        </div>
      )}
      {failedDrafts.length > 0 && (
        <Notice
          tone="warn"
          title={failedDrafts.length === 1 ? "Failed draft saved" : `${failedDrafts.length} failed drafts saved`}
          action={
            <button
              className="small"
              type="button"
              disabled={!canRestore}
              onClick={() => {
                if (restoreFailedDraft(kept, draftKey)) field.current?.focus();
              }}
            >
              Restore failed draft
            </button>
          }
        >
          {!canRestore && "Send or clear your current draft to restore the failed draft."}
        </Notice>
      )}
      <CommentList comments={comments} onRemove={(id) => onRemoveComment?.(id)} />
      <ComposerChips
        chips={chips}
        onRemove={(key) => {
          const gone = chips.find((chip) => chip.key === key);
          if (gone?.mention) setDraft((current) => withoutMention(current, gone.mention ?? ""));
          setChips((all) => removeChip(all, key));
        }}
      />
      <form
        className="composer"
        onSubmit={(event) => {
          event.preventDefault();
          send();
        }}
      >
        <IconButton
          icon={Paperclip}
          label="Attach files"
          tooltip="Attach files (or paste, or drop them here)"
          className="composer-tool"
          onClick={() => void choose()}
        />
        <input
          ref={picker}
          type="file"
          multiple
          hidden
          onChange={(event) => {
            attachFiles([...(event.target.files ?? [])]);
            event.target.value = "";
          }}
        />
        {slashOpen && (
          <SlashPicker
            id={pickerId}
            options={slashChoices}
            index={Math.min(slashPicked, slashChoices.length - 1)}
            onChoose={chooseSlash}
            onHover={setSlashPicked}
          />
        )}
        {pickerOpen && (
          <MentionPicker
            id={pickerId}
            files={found.files}
            index={picked}
            truncated={found.truncated}
            onChoose={chooseMention}
            onHover={setPicked}
          />
        )}
        <textarea
          ref={field}
          value={draft}
          aria-label="Message"
          placeholder={placeholder}
          role={pickerOpen || slashOpen ? "combobox" : undefined}
          aria-expanded={pickerOpen || slashOpen || undefined}
          aria-controls={pickerOpen || slashOpen ? pickerId : undefined}
          aria-activedescendant={
            pickerOpen
              ? mentionOptionId(pickerId, picked)
              : slashOpen
                ? slashOptionId(pickerId, Math.min(slashPicked, slashChoices.length - 1))
                : undefined
          }
          onChange={(event) => {
            setDraft(event.target.value);
            setCaret(event.target.selectionStart);
          }}
          onSelect={(event) => setCaret(event.currentTarget.selectionStart)}
          onPaste={(event) => {
            const files = [...event.clipboardData.files];
            if (files.length === 0) return;
            event.preventDefault();
            attachFiles(files);
          }}
          onKeyDown={(event) => {
            if (slashOpen) {
              const last = slashChoices.length - 1;
              if (event.key === "ArrowDown" || event.key === "ArrowUp") {
                event.preventDefault();
                const step = event.key === "ArrowDown" ? 1 : -1;
                setSlashPicked((index) => (index + step < 0 ? last : index + step > last ? 0 : index + step));
                return;
              }
              // Tab completes; Enter completes too unless the name is already whole, which sends it.
              const chosen = slashChoices[Math.min(slashPicked, last)];
              if (event.key === "Tab" || (event.key === "Enter" && !event.shiftKey && chosen.name !== slashQuery)) {
                event.preventDefault();
                chooseSlash(chosen);
                return;
              }
              if (event.key === "Escape") {
                event.preventDefault();
                setSlashDismissed(true);
                return;
              }
            }
            if (pickerOpen && mention) {
              const last = found.files.length - 1;
              if (event.key === "ArrowDown" || event.key === "ArrowUp") {
                event.preventDefault();
                const step = event.key === "ArrowDown" ? 1 : -1;
                setPicked((index) => (index + step < 0 ? last : index + step > last ? 0 : index + step));
                return;
              }
              if ((event.key === "Enter" && !event.shiftKey) || event.key === "Tab") {
                event.preventDefault();
                chooseMention(found.files[Math.min(picked, last)]);
                return;
              }
              if (event.key === "Escape") {
                event.preventDefault();
                setDismissed(mention.start);
                return;
              }
            }
            if (event.key !== "Enter") return;
            const modified = event.ctrlKey || event.metaKey;
            if (modified && event.shiftKey) {
              event.preventDefault();
              send("steer");
              return;
            }
            const sends = settings.sendKey === "enter" ? !event.shiftKey && !modified : modified;
            if (sends) {
              event.preventDefault();
              send();
            }
          }}
          rows={1}
        />
        <IconButton
          icon={Mic}
          label={recording ? "Recording: release to transcribe" : "Hold to talk"}
          tooltip={
            settings.pushToTalkKey === "off"
              ? "Hold to talk; release to transcribe into the message"
              : `Hold to talk (or hold ${settings.pushToTalkKey}); release to transcribe into the message`
          }
          className={`composer-tool mic${recording ? " recording" : ""}`}
          aria-pressed={recording}
          disabled={ptt.phase === "transcribing"}
          onPointerDown={(event) => {
            event.preventDefault();
            event.currentTarget.setPointerCapture(event.pointerId);
            dispatch({ type: "press", at: Date.now() });
          }}
          onPointerUp={() => dispatch({ type: "release", at: Date.now() })}
          onPointerCancel={() => dispatch({ type: "cancel" })}
          onClick={(event) => {
            // A keyboard click (no pointer) toggles: first starts, second transcribes.
            if (event.detail !== 0) return;
            dispatch(
              pttRef.current.phase === "recording" ? { type: "release", at: Date.now() } : { type: "press", at: Date.now() },
            );
          }}
        />
        <IconButton
          type="submit"
          icon={busy ? ListPlus : ArrowUp}
          label={busy ? "Queue" : "Send"}
          tooltip={offline ? "Imperium Core is not connected" : `${busy ? "Queue for after this turn" : "Send"} (${sendKeyLabel(settings.sendKey)})`}
          variant="primary"
          className="send"
          disabled={!ready || offline}
        />
      </form>
    </div>
  );
}
