// Workflow loader for the SessionStart hook: the root workflow with a "read before acting" directive, and a
// pointer-only instructions part (no CLAUDE.md text is injected; the host loads and reloads it). Import
// resolution is kept only for the check whether the user's ~/.claude/CLAUDE.md reaches the workflow's CLAUDE.md.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { homeDir, pluginRoot, str } from './hook-io.mjs';

export const SOURCES = ['startup', 'clear', 'compact', 'resume', 'fork'];

const fwd = (p) => String(p ?? '').replace(/\\/g, '/').replace(/\/+$/, '');
// Paths compare case-insensitively only where the filesystem does (Windows, default macOS), as the host's own import resolution does.
const FOLD_CASE = process.platform === 'win32' || process.platform === 'darwin';
const norm = (p) => {
  const n = fwd(path.resolve(String(p)));
  return FOLD_CASE ? n.toLowerCase() : n;
};

function readText(file) {
  return fs.readFileSync(file, 'utf8').replace(/^﻿/, '').split(/\r?\n/).join('\n').trim();
}

/** Resolve the workflow root: option workflowDir (env CLAUDE_PLUGIN_OPTION_WORKFLOWDIR) or the plugin root. */
export function workflowRoot(env = process.env) {
  let dir = str(env.CLAUDE_PLUGIN_OPTION_WORKFLOWDIR).trim();
  if (!dir) return { dir: fwd(pluginRoot(env)), custom: false };
  if (dir === '~' || dir.startsWith('~/') || dir.startsWith('~\\')) dir = path.join(homeDir(), dir.slice(1));
  return { dir: fwd(path.resolve(dir)), custom: true };
}

/** The user's Claude config directory (holds CLAUDE.md). */
export function userClaudeDir(env = process.env) {
  return env.CLAUDE_CONFIG_DIR ? env.CLAUDE_CONFIG_DIR : path.join(homeDir(), '.claude');
}

/** The path an `@` import line names: `\ ` is an escaped space, `~/` is home, relative paths resolve from dir. */
export function importPath(spec, dir) {
  let p = spec.trim().replace(/\\ /g, ' ');
  if (p.startsWith('~/') || p.startsWith('~\\')) p = path.join(homeDir(), p.slice(2));
  return path.resolve(dir, p);
}

export const MAX_DEPTH = 5;

const FENCE = /^\s*(`{3,}|~{3,})/;
// An `@` token that starts a line or follows whitespace; `\ ` is an escaped space. Emails (a@b.c) never match.
const INLINE_IMPORT = /(^|\s)@((?:\\ |[^\s`])+)/g;
const PATHLIKE = /[\\/]|\.[A-Za-z0-9]{1,8}$|^[A-Za-z]:/;

/** The path a mid-line `@` token names, or null when it does not look like a file path. */
function inlinePath(tok) {
  const t = tok.replace(/[.,;:!?)\]'"]+$/, '');
  return t && PATHLIKE.test(t) ? t : null;
}

/** The `@` import paths a CLAUDE.md-style text names. Like the host, imports inside fenced code blocks and inline code spans do not count. */
export function importSpecs(text) {
  const specs = [];
  let fence = null;
  for (const line of text.split('\n')) {
    const f = FENCE.exec(line);
    if (fence) {
      if (f && f[1][0] === fence[0] && f[1].length >= fence.length) fence = null;
      continue;
    }
    if (f) {
      fence = f[1];
      continue;
    }
    const whole = /^\s*@(\S.*)$/.exec(line);
    if (whole && !line.includes('`')) {
      specs.push(whole[1]);
      continue;
    }
    const parts = line.split(/(`+[^`]*`+)/);
    for (let i = 0; i < parts.length; i += 2) {
      for (const m of parts[i].matchAll(INLINE_IMPORT)) {
        const p = inlinePath(m[2]);
        if (p) specs.push(p);
      }
    }
  }
  return specs;
}

/**
 * The files a CLAUDE.md-style file reaches through `@` imports (itself included), depth MAX_DEPTH, each file
 * once. Returns a Set of normalised paths, or null when the top file cannot be read. Nothing is injected from them.
 */
export function reachedFiles(file, seen = new Set(), depth = 0) {
  let raw;
  try {
    raw = readText(file);
  } catch {
    return depth === 0 ? null : seen;
  }
  seen.add(norm(file));
  if (depth >= MAX_DEPTH) return seen;
  const dir = path.dirname(file);
  for (const spec of importSpecs(raw)) {
    const target = importPath(spec, dir);
    if (!seen.has(norm(target))) reachedFiles(target, seen, depth + 1);
  }
  return seen;
}

/** True when the user's CLAUDE.md reaches the workflow's CLAUDE.md through `@` imports (any depth up to 5). */
export function userImportsWorkflow(root, env = process.env) {
  const seen = reachedFiles(path.join(userClaudeDir(env), 'CLAUDE.md'));
  return !!seen && seen.has(norm(path.join(root, 'CLAUDE.md')));
}

const HOW = { compact: 'compacted', resume: 'resumed', fork: 'forked' };
const HOW_ANY = { ...HOW, clear: 'cleared' };

/** The loader preamble for a session start source and workflow root, with recovery notes when the context was compacted, resumed or forked. */
export function directive(source, root) {
  const resumed = Object.hasOwn(HOW, source);
  const lines = [
    `[Imperium Doctrine workflow loader, source=${source || 'startup'}] Root only; subagents ignore this message. The root workflow ${root}/workflows/AGENTS.root.md follows; its relative links and the paths here resolve from its folder. It applies in every working and added directory, not just this repository.`,
  ];
  if (resumed) {
    lines.push(`Context was ${HOW[source]}: summaries are pointers, not rules; follow \`doctrine:recovery\` (Context recovery) before taking action.`);
  }
  lines.push(`${resumed ? 'Before work, re-read' : 'Before acting, read'} the intake owners named in its owner index (at least root-delegation.md#delegation-default), then load owners by trigger, even if the host demands another first call.`);
  return lines.join('\n');
}

/**
 * The workflow part: directive plus the full root workflow. Returns { full, pointer } (pointer is the short
 * fallback when full would not fit), a bare note when the root workflow is unreadable, or null.
 */
export function buildWorkflowPart(source, env = process.env) {
  const { dir: root } = workflowRoot(env);
  const file = `${root}/workflows/AGENTS.root.md`;
  let text;
  try {
    text = readText(file);
  } catch {
    const note = `[Imperium Doctrine workflow loader] ${file} could not be read. Read it and ${root}/CLAUDE.md yourself before acting, as the top-level root.`;
    return { full: note, pointer: note, unreadable: true };
  }
  const head = directive(source, root);
  // Links stay relative: making them absolute would add about 2,000 characters and push the file over the cap. The
  // directive names the install path once; a longer install path grows every use, so the header stays relative.
  const body = text;
  return {
    full: `${head}\n\n${body}`,
    pointer: `${head}\nThe root workflow is too large to inject here: read ${file} in full before acting.`,
  };
}

/**
 * The instructions part, pointer-only: no file text is injected (the host loads CLAUDE.md itself and reloads it
 * after clear/compact/resume/fork, so a copy only duplicates it). startup: silent when the user's CLAUDE.md reaches the workflow's CLAUDE.md, else a pointer
 * to the workflow's CLAUDE.md and AGENTS.md. clear/compact/resume/fork: a short note that the user's CLAUDE.md
 * and the files it imports are the rules again. Returns { full, pointer } (identical) or null.
 */
export function buildInstructionsPart(source, env = process.env) {
  const { dir: root } = workflowRoot(env);
  try {
    readText(`${root}/workflows/AGENTS.root.md`);
  } catch {
    return null; // the workflow part already names the unreadable path
  }
  const wfFile = `${root}/CLAUDE.md`;
  const wfAgents = `${root}/AGENTS.md`;
  // The install path appears once per note: it can be long, and every use counts against the combined budget.
  const both = `CLAUDE.md and AGENTS.md in ${root}/`;
  const userFile = fwd(path.join(userClaudeDir(env), 'CLAUDE.md'));
  const seen = reachedFiles(userFile);
  const reached = !!seen && seen.has(norm(wfFile));
  const reinject = Object.hasOwn(HOW_ANY, source);
  const mk = (text) => ({ full: text, pointer: text });
  if (!reinject) {
    return reached ? null : mk(`Read ${both} before acting: your CLAUDE.md does not import them.`);
  }
  const head = `Context was ${HOW_ANY[source]}: summaries are pointers, not rules.`;
  const tail = 'Reread any section you hold only as a summary before acting. Subagents ignore this message.';
  if (!seen) return mk(`${head} Read ${both} before acting. ${tail}`);
  const named = reached ? ` (${seen.has(norm(wfAgents)) ? both : `CLAUDE.md in ${root}/`})` : '';
  const extra = reached ? '' : ` Also read ${both}.`;
  return mk(`${head} Your ${userFile} and the files it imports${named} apply again; the host reloads them.${extra} ${tail}`);
}
