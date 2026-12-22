import fs from 'node:fs';
import path from 'node:path';
import { err, ok } from '../result.mjs';

/** Maximum rows retained per source. */
export const MAX_ROWS = 50;
const MAX_DIRECTORY_ENTRIES = 256;
const MAX_FILE_BYTES = 128 * 1024;
const OPEN_READ = fs.constants.O_RDONLY | (fs.constants.O_NONBLOCK ?? 0) | (fs.constants.O_NOFOLLOW ?? 0);

/** A bounded, single-line identifier. */
export const isId = (value) => typeof value === 'string' && /^[A-Za-z0-9][A-Za-z0-9._-]{0,119}$/.test(value);

/** A portable file or directory segment, including on Windows. */
export const isPathId = (value) => isId(value) && !value.endsWith('.') &&
  !/^(?:con|prn|aux|nul|com[0-9]|lpt[0-9])(?:\.|$)/i.test(value);

/** A representable, nonnegative epoch millisecond timestamp. */
export const isTimestamp = (value) => Number.isSafeInteger(value) && value >= 0 && value <= 8.64e15;

/** Parse an epoch millisecond value or a canonical UTC time. */
export function timeOf(value) {
  if (isTimestamp(value)) return value;
  if (typeof value !== 'string' || !/^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d{3})?Z$/.test(value)) return null;
  const millis = Date.parse(value);
  if (!isTimestamp(millis)) return null;
  return new Date(millis).toISOString() === value.replace(/T(\d\d:\d\d:\d\d)Z$/, 'T$1.000Z') ? millis : null;
}

/** Accept an explicit native absolute path on a local volume. */
export function localPath(value) {
  if (typeof value !== 'string' || /[\x00-\x1f\x7f]/.test(value)) return null;
  const absolute = process.platform === 'win32'
    ? /^[a-z]:[\\/][^:]*$/i.test(value)
    : path.isAbsolute(value) && !value.startsWith('//');
  return absolute ? path.normalize(value) : null;
}

/** Translate file errors without exposing the path or source content. */
export const fileError = (error) => err(error?.code === 'ENOENT' ? 'missing' : 'unreadable');

/** Read stable bytes from a regular file with a caller-selected size limit, refusing final links. */
export function readBytes(file, limit = MAX_FILE_BYTES) {
  let fd;
  try {
    const entry = fs.lstatSync(file);
    if (!entry.isFile()) return err('unreadable');
    if (entry.size > limit) return err('over limit');
    fd = fs.openSync(file, OPEN_READ);
    const start = fs.fstatSync(fd);
    if (!start.isFile() || entry.dev !== start.dev || entry.ino !== start.ino) return err('unreadable');
    if (start.size > limit) return err('over limit');
    const buffer = Buffer.alloc(start.size);
    let offset = 0;
    while (offset < buffer.length) {
      const count = fs.readSync(fd, buffer, offset, buffer.length - offset, offset);
      if (count === 0) return err('changed while reading');
      offset += count;
    }
    const end = fs.fstatSync(fd);
    if (end.mtimeMs !== start.mtimeMs || end.ctimeMs !== start.ctimeMs || end.size !== start.size) return err('changed while reading');
    return ok({ bytes: buffer, at: Math.trunc(end.mtimeMs) });
  } catch (error) {
    return fileError(error);
  } finally {
    if (fd !== undefined) fs.closeSync(fd);
  }
}

/** Read bounded, stable UTF-8 text from a regular file, dropping a leading BOM. */
export function readFile(file, limit) {
  const read = readBytes(file, limit);
  if (!read.ok) return read;
  const { bytes, at } = read.value;
  return ok({ text: bytes.toString('utf8').replace(/^\uFEFF/, ''), at });
}

/** Parse a bounded JSON file without disclosing source text or parser diagnostics. */
export function readJson(file, limit) {
  const read = readFile(file, limit);
  if (!read.ok) return read;
  try {
    return ok({ value: JSON.parse(read.value.text), at: read.value.at });
  } catch {
    return err('invalid data');
  }
}

/** Read a bounded directory without following a link at its final component. */
export function entriesOf(dir) {
  try {
    if (!fs.lstatSync(dir).isDirectory()) return err('unreadable');
    const stream = fs.opendirSync(dir);
    try {
      const entries = [];
      for (let entry = stream.readSync(); entry; entry = stream.readSync()) {
        if (entries.length === MAX_DIRECTORY_ENTRIES) return err('over limit');
        entries.push(entry);
      }
      return ok(entries.toSorted((a, b) => a.name.localeCompare(b.name)));
    } finally {
      stream.closeSync();
    }
  } catch (error) {
    return fileError(error);
  }
}

/** Attach the source's observation clock for age reporting. */
export const observed = (value, at) => ok({ value, at });
