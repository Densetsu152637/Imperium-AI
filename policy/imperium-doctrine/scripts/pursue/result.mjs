// Result values for the pursue modules: { ok: true, value } or { ok: false, error }. Synchronous code never throws;
// third-party code that may throw is wrapped with tryCatch, and an awaited promise with toResult.
import fs from 'node:fs';
import path from 'node:path';
import { dataDir } from '../hooks/lib/data-dir.mjs';

export const ok = (value) => ({ ok: true, value });
export const err = (error) => ({ ok: false, error: String(error) });

/** fn() as a Result: its value, or its exception's message. */
export function tryCatch(fn) {
  try {
    return ok(fn());
  } catch (e) {
    return err(e?.message ?? e);
  }
}

/** An awaited promise as a Result: its value, or its rejection's message. */
export async function toResult(promise) {
  try {
    return ok(await promise);
  } catch (e) {
    return err(e?.message ?? e);
  }
}

/** Apply fn to a successful Result's value (fn returns a Result); an error passes through. */
export const andThen = (r, fn) => (r.ok ? fn(r.value) : r);

/** The pursue data folder: ${CLAUDE_PLUGIN_DATA}/pursue. */
export function pursueDir(env = process.env) {
  return path.join(dataDir(env), 'pursue');
}

/** Read a UTF-8 text file (BOM dropped) as a Result; a missing file is the error "missing". */
export function readText(file) {
  if (!fs.existsSync(file)) return err('missing');
  return tryCatch(() => fs.readFileSync(file, 'utf8').replace(/^﻿/, ''));
}

/** Write a text file atomically (temporary file, then rename), creating its folder. */
export function writeTextAtomic(file, text) {
  return tryCatch(() => {
    fs.mkdirSync(path.dirname(file), { recursive: true });
    const tmp = `${file}.${process.pid}.tmp`;
    fs.writeFileSync(tmp, text, 'utf8');
    fs.renameSync(tmp, file);
    return file;
  });
}

/** Parse JSON text as a Result. */
export const parseJson = (text) => tryCatch(() => JSON.parse(text));

/** True for a plain (non-array, non-null) object. */
export const isObject = (v) => v !== null && typeof v === 'object' && !Array.isArray(v);

/** True for a non-empty string. */
export const isText = (v) => typeof v === 'string' && v.trim() !== '';
