#!/usr/bin/env node
// SubagentStart, Doctrine plugin agents only (agent_type "doctrine:<profile>"; hooks.json matcher "^doctrine:").
// Injects the leaf entrance and Claude leaf controls from the plugin root or the workflowDir option as
// hookSpecificOutput.additionalContext, so a plugin-agent leaf starts with its entrance in context and needs no
// bootstrap reads. The header also names the session's report inbox (from session_id), the folder the leaf writes
// its result file to before handing back the pointer line. The agent's own body is its profile. Over MAX_CHARS the part becomes a short pointer to the file;
// text is never cut mid-rule. Other subagents (general-purpose and the like) get nothing. Fails open.
import fs from 'node:fs';
import { isMain, runHook, str } from './lib/hook-io.mjs';
import { inboxDir, slashed } from './lib/report-inbox.mjs';
import { PLUGIN_AGENT_TYPE } from './lib/result-block.mjs';
import { section } from '../check-docs/markdown.mjs';
import { workflowRoot } from './lib/workflow-loader.mjs';

export const MAX_CHARS = 9500;
export const LEAF_FILE = 'workflows/AGENTS.leaf.md';
export const CLAUDE_ADAPTER = 'hosts/claude-code.md';

/** An older workflow checkout may have no adapter or no Leaf section. */
export function claudeLeafControls(root) {
  try {
    const adapter = fs.readFileSync(`${root}/${CLAUDE_ADAPTER}`, 'utf8').replace(/\r\n/g, '\n');
    return section(adapter, 'Leaf')?.lines.join('\n').trim() ?? '';
  } catch {
    return '';
  }
}

/** The inbox sentence for a session, or '' when the session id is unknown. */
export function inboxLine(sessionId, env = process.env) {
  if (!str(sessionId)) return '';
  return ` Your report inbox: ${slashed(inboxDir(sessionId, env))}/ (write your result file <task-id>.r<N>.md there, then hand back its pointer line).`;
}

function head(agentType, dir, inbox) {
  return `[Imperium Doctrine leaf entrance] You run as agent ${agentType}, a leaf. Your entrance ${dir}/${LEAF_FILE} follows in full, so do not read it again; its relative links resolve from ${dir}/workflows/.${inbox}`;
}

/** The start part for a plugin agent, or null when the input is not one or the entrance cannot be read. */
export function buildStartPart(agentType, env = process.env, sessionId = '') {
  const inbox = inboxLine(sessionId, env);
  const { dir } = workflowRoot(env);
  let text;
  try {
    text = fs.readFileSync(`${dir}/${LEAF_FILE}`, 'utf8').replace(/^﻿/, '').split(/\r?\n/).join('\n').trim();
  } catch {
    return `[Imperium Doctrine leaf entrance] You run as agent ${agentType}, a leaf. The leaf entrance ${dir}/${LEAF_FILE} could not be read by the start hook: read it before any other work.${inbox}`;
  }
  const full = `${head(agentType, dir, inbox)}\n\n${text}`;
  if (full.length <= MAX_CHARS) {
    const controls = claudeLeafControls(dir);
    if (!controls) return full;
    const route = `Claude leaf controls are in ${dir}/${CLAUDE_ADAPTER}#leaf.`;
    const combined = `${full}\n\nRelative links below resolve from ${dir}/hosts/.\n\n${controls}`;
    if (combined.length <= MAX_CHARS) return combined;
    const pointer = `${full}\n\n${route}`;
    return pointer.length <= MAX_CHARS ? pointer : full;
  }
  return `[Imperium Doctrine leaf entrance] You run as agent ${agentType}, a leaf. The entrance is too large to inject here: read ${dir}/${LEAF_FILE} before any other work.${inbox}`;
}

/** SubagentStart input for a Doctrine agent type: returns additionalContext carrying the leaf entrance, or null for other agents and events. */
export function handle(input, env = process.env) {
  if (str(input.hook_event_name) !== 'SubagentStart') return null;
  const agentType = str(input.agent_type);
  if (!PLUGIN_AGENT_TYPE.test(agentType)) return null;
  const text = buildStartPart(agentType, env, str(input.session_id));
  if (!text) return null;
  return { hookSpecificOutput: { hookEventName: 'SubagentStart', additionalContext: text } };
}

if (isMain(import.meta.url)) await runHook('subagent-start', handle);
