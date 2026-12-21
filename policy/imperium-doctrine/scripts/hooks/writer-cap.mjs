#!/usr/bin/env node
import { isMain, preToolDecision, runHook, str } from './lib/hook-io.mjs';
import { readOwnerOverrides } from './lib/owner-overrides.mjs';
import {
  bindWriter, cancelReservation, confirmResume, reserve, resumeWriter, stopWriter, withWriterRegistry,
} from './lib/writer-registry.mjs';

const WRITER_PROFILES = new Set(['implementer', 'tester', 'local-fixer', 'mechanical-fixer', 'local-mechanical-fixer']);
const NATIVE = new Set(['Agent', 'Task']);
const A_START = 'mcp__imperium__start_session';
const A_STOP = 'mcp__imperium__stop_session';

function writerProfile(value) {
  const name = str(value).trim().toLowerCase().replace(/^doctrine[:-]/, '');
  return WRITER_PROFILES.has(name) ? name : '';
}

function repository(brief) {
  const fields = [...str(brief).matchAll(/^repo:[ \t]+([^\r\n]+)$/gmi)];
  if (fields.length !== 1) return '';
  const key = fields[0][1].trim().replace(/\\/g, '/').replace(/\/+$/, '').toLowerCase();
  return /^[a-z0-9][a-z0-9._/-]*(?:\/[a-z0-9][a-z0-9._/-]*)?$/.test(key) ? key : '';
}

function remoteResponse(output) {
  if (output?.isError) return null;
  if (output?.structuredContent) return output.structuredContent;
  if (str(output?.session_id)) return output;
  const items = Array.isArray(output) ? output : output?.content;
  const body = items?.find?.((entry) => entry.type === 'text')?.text ?? str(output);
  try {
    return JSON.parse(body);
  } catch {
    return null;
  }
}

function preToolOperation(tool, args, call) {
  if (tool === 'SendMessage') {
    const agent = str(args.to).trim();
    return agent && call ? { apply: resumeWriter, agent } : null;
  }
  const profile = tool === A_START
    ? (args.read_only === true ? '' : 'aedile')
    : NATIVE.has(tool) ? writerProfile(args.subagent_type) : '';
  if (!profile) return null;
  const repo = repository(args.prompt);
  if (!repo) return { reason: 'Writer brief is missing a usable repository. add repo: owner/repository on its own line.' };
  if (!call) return { reason: 'Writer dispatch has no tool-use ID.' };
  return { apply: reserve, profile, repo };
}

function lifecycleOperation(input, tool, args, call) {
  const event = input.hook_event_name;
  const profile = writerProfile(input.agent_type);
  const agent = str(input.agent_id).trim();
  if (agent && profile && event === 'SubagentStart') {
    return {
      profile, agent,
      apply: (db, context) => {
        confirmResume(db, context);
        bindWriter(db, context);
      },
    };
  }
  if (agent && profile && event === 'SubagentStop') return { apply: stopWriter, profile, agent };
  if (['PostToolUseFailure', 'PermissionDenied'].includes(event) && call && (NATIVE.has(tool) || tool === A_START)) {
    return { apply: cancelReservation };
  }
  if (event !== 'PostToolUse') return null;
  if (tool === A_START && call) {
    const remote = str(remoteResponse(input.tool_response)?.session_id);
    if (remote) return { apply: bindWriter, profile: 'aedile', agent: remote };
  }
  if (tool === A_STOP && str(args.session_id) && remoteResponse(input.tool_response)?.stopped === true) {
    return { apply: stopWriter, profile: 'aedile', agent: args.session_id };
  }
  return null;
}

const deny = (reason) => preToolDecision('deny', `DOCTRINE-DENY:writer-cap: ${reason}`);

export async function handle(input, env = process.env, now = Date.now()) {
  const isPre = input.hook_event_name === 'PreToolUse';
  const tool = str(input.tool_name);
  const args = input.tool_input ?? {};
  const parent = str(input.session_id).trim();
  const call = str(input.tool_use_id).trim();
  const op = isPre ? preToolOperation(tool, args, call) : lifecycleOperation(input, tool, args, call);
  if (!op) return null;
  try {
    const cap = readOwnerOverrides(env).implementers_per_repo;
    if (!cap) return null;
    if (!parent || op.reason) return isPre ? deny(op.reason ?? 'Missing session ID.') : null;
    const reason = await withWriterRegistry(env, now, (db) => op.apply(db, { ...op, parent, call, cap, now }));
    return reason ? deny(reason) : null;
  } catch {
    return isPre ? deny('The writer registry or owner overrides are unavailable.') : null;
  }
}

if (isMain(import.meta.url)) await runHook('writer-cap', handle);
