#!/usr/bin/env node
import { isMain, preToolDecision, runHook, str } from './lib/hook-io.mjs';
import { readOwnerOverrides } from './lib/owner-overrides.mjs';
import {
  bindWriter, completeNativeWriter, confirmResume, openReservations, releaseReservation, reserve, resumeWriter,
  stopWriter, withWriterRegistry,
} from './lib/writer-registry.mjs';

const WRITER_PROFILES = new Set(['implementer', 'tester', 'local-fixer', 'mechanical-fixer', 'local-mechanical-fixer']);
const NATIVE = new Set(['Agent', 'Task']);
const A_START = 'mcp__imperium__start_session';
const A_SEND = 'mcp__imperium__send_message';

export function writerProfile(value) {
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
  if (tool === 'SendMessage' || tool === A_SEND) {
    const remote = tool === A_SEND;
    const agent = remote ? str(args.session_id).trim() : str(args.to);
    if (!agent) return null;
    return call ? { apply: resumeWriter, agent, remote } : { reason: 'Writer resume has no tool-use ID.' };
  }
  const profile = tool === A_START
    ? (args.read_only === true ? '' : 'aedile')
    : NATIVE.has(tool) ? writerProfile(args.subagent_type) : '';
  if (!profile) return null;
  const repo = repository(args.prompt);
  if (!repo) return { reason: 'Writer brief is missing a usable repository. add repo: owner/repository on its own line.' };
  if (!call) return { reason: 'Writer dispatch has no tool-use ID.' };
  return { apply: reserve, profile, repo, foregroundProofEligible: tool === 'Agent' && args.run_in_background !== true };
}

function exactHookId(value) {
  const id = str(value);
  return id === id.trim() ? id : '';
}

function nativeCompletionOperation(input, args) {
  if (args.run_in_background === true) return null;
  const output = input.tool_response;
  if (!output || typeof output !== 'object' || Array.isArray(output) || output.isError) return null;
  if (output.status !== 'completed') return null;
  const agent = exactHookId(output.agentId);
  const profile = writerProfile(args.subagent_type);
  if (!agent || !profile || !exactHookId(input.session_id) || !exactHookId(input.tool_use_id)) return null;
  return { apply: completeNativeWriter, profile, agent };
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
  if (event === 'PermissionDenied' && call && (NATIVE.has(tool) || tool === A_START || tool === 'SendMessage' || tool === A_SEND)) {
    return { apply: releaseReservation };
  }
  if (event !== 'PostToolUse') return null;
  if (tool === 'Agent') return nativeCompletionOperation(input, args);
  if (tool === A_START && call) {
    const remote = str(remoteResponse(input.tool_response)?.session_id);
    if (remote) return { apply: bindWriter, profile: 'aedile', agent: remote };
  }
  if (tool === A_SEND && call) {
    const remote = str(remoteResponse(input.tool_response)?.session_id);
    if (remote && remote === args.session_id) {
      return { apply: confirmResume, agent: remote, profile: 'aedile' };
    }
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
    const reason = await withWriterRegistry(env, (db) => op.apply(db, { ...op, parent, call, cap, now }));
    return reason ? deny(reason) : null;
  } catch {
    return isPre ? deny('The writer registry or owner overrides are unavailable.') : null;
  }
}

async function recover(args, env) {
  const [command, parent, call, ...extra] = args;
  if (command === 'list' && args.length === 1) {
    const rows = await withWriterRegistry(env, openReservations);
    process.stdout.write(JSON.stringify(rows, null, 2) + '\n');
    return;
  }
  if (command === 'release-verified-stopped' && parent && call && !extra.length) {
    await withWriterRegistry(env, (db) => releaseReservation(db, {
      parent, call, now: Date.now(), verifiedStop: true,
    }));
    return;
  }
  process.stderr.write('Usage: writer-cap.mjs list | release-verified-stopped <parent> <call>\n');
  process.exitCode = 2;
}

if (isMain(import.meta.url)) {
  const args = process.argv.slice(2);
  if (args.length) await recover(args, process.env);
  else await runHook('writer-cap', handle);
}
