import { closeSync, constants, fstatSync, lstatSync, openSync, readSync } from 'node:fs';
import { isAbsolute } from 'node:path';
import { pathToFileURL } from 'node:url';
import { createIndex, deleteChunk, indexChunk, rank } from './ranking.mjs';

const RETENTION_MS = 7 * 24 * 60 * 60 * 1000;
const MAX_SOURCES = 32;
const MAX_BYTES = 16 * 1024 * 1024;
const BUSY_TIMEOUT_MS = 750;
const SCHEMA_VERSION = 1;
const APPLICATION_ID = 0x44435458; // DCTX
const SQLITE_READONLY_ROLLBACK = 776;
const SQLITE_HEADER_BYTES = 100;
const USER_VERSION_OFFSET = 60;
const APPLICATION_ID_OFFSET = 68;
const SQLITE_MAGIC = Buffer.from('SQLite format 3\0');

function transact(db, begin, operation) {
  db.exec(begin);
  try {
    const result = operation();
    db.exec('COMMIT');
    return result;
  } catch (error) {
    try {
      db.exec('ROLLBACK');
    } catch {
      // SQLite can already have rolled back, for example on disk exhaustion.
    }
    throw error;
  }
}

function databaseIdentity(db) {
  const { application_id: application } = db.prepare('PRAGMA application_id').get();
  const { user_version: version } = db.prepare('PRAGMA user_version').get();
  return { application, version };
}

function isContextIndex({ application, version }) {
  return application === APPLICATION_ID && version === SCHEMA_VERSION;
}

function requireContextIndex(db) {
  if (!isContextIndex(databaseIdentity(db))) throw new Error('Uninitialized or unsupported context index');
}

function initialize(db) {
  if (isContextIndex(databaseIdentity(db))) return;

  transact(db, 'BEGIN IMMEDIATE', () => {
    const identity = databaseIdentity(db);
    if (isContextIndex(identity)) return;
    if (identity.application !== 0 || identity.version !== 0 || db.prepare('SELECT 1 FROM sqlite_schema LIMIT 1').get()) {
      throw new Error('Uninitialized or unsupported context index');
    }

    db.exec(`
      CREATE TABLE sources (
        id TEXT PRIMARY KEY NOT NULL,
        tool TEXT NOT NULL,
        time INTEGER NOT NULL,
        bytes INTEGER NOT NULL CHECK (bytes > 0),
        parts INTEGER NOT NULL CHECK (parts > 0)
      ) STRICT;
      CREATE INDEX sources_by_time ON sources(time DESC, id);
      CREATE TABLE chunks (
        rowid INTEGER PRIMARY KEY,
        source_id TEXT NOT NULL REFERENCES sources(id) ON DELETE CASCADE,
        part INTEGER NOT NULL CHECK (part >= 0),
        start_line INTEGER NOT NULL CHECK (start_line >= 1),
        end_line INTEGER NOT NULL CHECK (end_line >= start_line),
        text TEXT NOT NULL,
        UNIQUE (source_id, part)
      ) STRICT;
    `);
    createIndex(db);
    db.exec(`PRAGMA application_id = ${APPLICATION_ID}; PRAGMA user_version = ${SCHEMA_VERSION}`);
  });
}

function scopeFile(scope) {
  if (typeof scope?.file !== 'string' || !isAbsolute(scope.file)) {
    throw new Error('Invalid context index scope');
  }
  return scope.file;
}

function connect(location, setup, { readOnly = false, timeout = BUSY_TIMEOUT_MS } = {}) {
  const { DatabaseSync } = process.getBuiltinModule('node:sqlite') ?? {};
  if (!DatabaseSync) throw new Error('SQLite is unavailable');
  const db = new DatabaseSync(location, { readOnly, enableForeignKeyConstraints: true });
  try {
    db.exec(`PRAGMA busy_timeout = ${timeout}`);
    if (!readOnly) db.exec('PRAGMA secure_delete = ON');
    setup(db);
    return db;
  } catch (error) {
    db.close();
    throw error;
  }
}

function requireContextHeader(file) {
  // Inspect only SQLite's fixed header before allowing any rollback to touch this path.
  const entry = lstatSync(file);
  if (!entry.isFile() || entry.nlink !== 1) throw new Error('Unsafe context index file');
  const fd = openSync(file, constants.O_RDONLY | (constants.O_NOFOLLOW ?? 0));
  try {
    const opened = fstatSync(fd);
    if (opened.dev !== entry.dev || opened.ino !== entry.ino || opened.nlink !== 1) {
      throw new Error('Unsafe context index file');
    }
    const header = Buffer.alloc(SQLITE_HEADER_BYTES);
    if (readSync(fd, header, 0, header.length, 0) !== header.length
      || !header.subarray(0, SQLITE_MAGIC.length).equals(SQLITE_MAGIC)
      || !isContextIndex({
        application: header.readUInt32BE(APPLICATION_ID_OFFSET),
        version: header.readUInt32BE(USER_VERSION_OFFSET),
      })) {
      throw new Error('Uninitialized or unsupported context index');
    }
  } finally {
    closeSync(fd);
  }
}

function openExistingWriter(file, timeout) {
  const location = pathToFileURL(file);
  location.searchParams.set('mode', 'rw');
  return connect(location, requireContextIndex, { timeout });
}

function openReader(file, timeout = BUSY_TIMEOUT_MS) {
  const openReadOnly = () => connect(file, requireContextIndex, { readOnly: true, timeout });
  try {
    return openReadOnly();
  } catch (error) {
    if (error?.code !== 'ERR_SQLITE_ERROR' || error.errcode !== SQLITE_READONLY_ROLLBACK) throw error;
    // SQLite itself rolls back the interrupted write during its first read.
    requireContextHeader(file);
    openExistingWriter(file, timeout).close();
    return openReadOnly();
  }
}

function prepareDeletion(db) {
  return {
    chunkIds: db.prepare('SELECT rowid FROM chunks WHERE source_id = ?'),
    deleteSource: db.prepare('DELETE FROM sources WHERE id = ?'),
  };
}

function prepareStatements(db) {
  return {
    ...prepareDeletion(db),
    metadata: db.prepare('SELECT id, tool, time, bytes, parts FROM sources WHERE id = ?'),
    insertSource: db.prepare('INSERT INTO sources (id, tool, time, bytes, parts) VALUES (?, ?, ?, ?, ?)'),
    insertChunk: db.prepare(`
      INSERT INTO chunks (source_id, part, start_line, end_line, text) VALUES (?, ?, ?, ?, ?)
    `),
    sourceChunks: db.prepare(`
      SELECT part, start_line AS start, end_line AS "end", text
      FROM chunks WHERE source_id = ? ORDER BY part
    `),
    evictions: db.prepare(`
      WITH newest AS (
        SELECT id, time,
               ROW_NUMBER() OVER retained_order AS retained_count,
               SUM(bytes) OVER retained_order AS retained_bytes
        FROM sources
        WINDOW retained_order AS (
          ORDER BY time DESC, id ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW
        )
      )
      SELECT id FROM newest WHERE time <= ? OR retained_count > ? OR retained_bytes > ?
    `),
    list: db.prepare(`
      SELECT id, tool, time, bytes, parts
      FROM sources WHERE time > ? ORDER BY time DESC, id LIMIT ?
    `),
    read: db.prepare(`
      SELECT sources.id, chunks.part, chunks.start_line AS start, chunks.end_line AS "end", chunks.text
      FROM chunks JOIN sources ON sources.id = chunks.source_id
      WHERE sources.id = ? AND chunks.part = ? AND sources.time > ?
    `),
    rankedChunk: db.prepare(`
      SELECT sources.id, chunks.part, chunks.start_line AS start, chunks.end_line AS "end", chunks.text
      FROM chunks JOIN sources ON sources.id = chunks.source_id
      WHERE chunks.rowid = ? AND sources.time > ?
    `),
  };
}

function isLocator(value) {
  return typeof value === 'string' && /^[0-9a-f]{64}$/u.test(value);
}

function isChunk(chunk, index) {
  return chunk && chunk.part === index
    && Number.isSafeInteger(chunk.start) && chunk.start > 0
    && Number.isSafeInteger(chunk.end) && chunk.end >= chunk.start
    && typeof chunk.text === 'string' && chunk.text.length > 0;
}

function isSource(source) {
  return source && isLocator(source.id)
    && typeof source.tool === 'string' && source.tool.length > 0
    && Number.isSafeInteger(source.time) && Number.isSafeInteger(source.bytes)
    && source.bytes > 0 && source.bytes <= MAX_BYTES
    && Array.isArray(source.chunks) && source.chunks.length > 0
    && source.chunks.every(isChunk)
    && source.chunks.reduce((bytes, chunk) => bytes + Buffer.byteLength(chunk.text), 0) === source.bytes;
}

function isEquivalent(statements, existing, source) {
  if (existing.tool !== source.tool || existing.bytes !== source.bytes || existing.parts !== source.chunks.length) {
    return false;
  }
  const chunks = statements.sourceChunks.all(source.id);
  return chunks.length === existing.parts && chunks.every((chunk, index) => {
    const submitted = source.chunks[index];
    return chunk.part === submitted.part && chunk.start === submitted.start
      && chunk.end === submitted.end && chunk.text === submitted.text;
  });
}

function deleteSource(db, statements, id) {
  for (const { rowid } of statements.chunkIds.all(id)) {
    deleteChunk(db, rowid);
  }
  statements.deleteSource.run(id);
}

function putSource(db, statements, source) {
  if (!isSource(source)) return false;

  return transact(db, 'BEGIN IMMEDIATE', () => {
    const cutoff = Date.now() - RETENTION_MS;
    if (source.time <= cutoff) return false;

    const existing = statements.metadata.get(source.id);
    if (existing) {
      if (!isEquivalent(statements, existing, source)) return false;
    } else {
      statements.insertSource.run(source.id, source.tool, source.time, source.bytes, source.chunks.length);
      for (const chunk of source.chunks) {
        const { lastInsertRowid } = statements.insertChunk.run(
          source.id, chunk.part, chunk.start, chunk.end, chunk.text,
        );
        indexChunk(db, Number(lastInsertRowid), chunk.text);
      }
    }

    const evictions = statements.evictions.all(cutoff, MAX_SOURCES, MAX_BYTES);
    for (const { id } of evictions) deleteSource(db, statements, id);
    return !evictions.some(({ id }) => id === source.id);
  });
}

function searchChunks(db, statements, query, limit) {
  return transact(db, 'BEGIN', () => {
    const cutoff = Date.now() - RETENTION_MS;
    // Rank and fetch from one snapshot: a concurrent put can evict and reuse rowids.
    return rank(db, query, limit, cutoff).flatMap(({ rowid, score }) => {
      const chunk = statements.rankedChunk.get(rowid, cutoff);
      return chunk ? [{ ...chunk, score }] : [];
    });
  });
}

function removeSource(db, statements, id) {
  if (!isLocator(id)) return false;
  return transact(db, 'BEGIN IMMEDIATE', () => {
    const source = statements.metadata.get(id);
    if (!source) return false;
    deleteSource(db, statements, id);
    return source.time > Date.now() - RETENTION_MS;
  });
}

/**
 * Delete expired sources and index entries from an existing managed database.
 * Uses no busy wait and never creates or unlinks a database. Failures throw.
 */
export function pruneStore(scope, now) {
  if (!Number.isSafeInteger(now) || now < 0) throw new Error('Invalid context index prune time');
  const file = scopeFile(scope);
  // Verify ownership before opening for write. Recovery and pruning both skip busy scopes.
  openReader(file, 0).close();
  const db = openExistingWriter(file, 0);
  try {
    return transact(db, 'BEGIN IMMEDIATE', () => {
      requireContextIndex(db);
      const expired = db.prepare('SELECT id FROM sources WHERE time <= ?').all(now - RETENTION_MS);
      if (!expired.length) return 0;
      const statements = prepareDeletion(db);
      for (const { id } of expired) deleteSource(db, statements, id);
      return expired.length;
    });
  } finally {
    db.close();
  }
}

/**
 * Open the database for a scope resolved by policy. SQLite and I/O failures throw.
 * The caller must close the connection. Writes commit before returning.
 * Read-only opens require an existing, initialized database.
 */
export function openStore(scope, { readOnly = false } = {}) {
  const file = scopeFile(scope);
  const db = readOnly ? openReader(file) : connect(file, initialize);
  try {
    const statements = prepareStatements(db);

    return {
      /** Insert or retry a source. Returns true only if that evidence is retained. */
      put: (source) => putSource(db, statements, source),
      /** Rank live matching chunks, returning each with its source and score. */
      search: (query, limit = 10) => searchChunks(db, statements, query, limit),
      /** Return one live chunk by source and part, or null. */
      read(id, part) {
        if (!isLocator(id) || !Number.isSafeInteger(part) || part < 0) return null;
        const chunk = statements.read.get(id, part, Date.now() - RETENTION_MS);
        return chunk ? { ...chunk } : null;
      },
      /** List live sources newest first, omitting all stored evidence text. */
      list(limit = MAX_SOURCES) {
        if (!Number.isSafeInteger(limit) || limit <= 0) return [];
        return statements.list.all(Date.now() - RETENTION_MS, Math.min(limit, MAX_SOURCES))
          .map((source) => ({ ...source }));
      },
      /** Delete one source and its search index entries. Returns true if it was live. */
      remove: (id) => removeSource(db, statements, id),
      /** Release the SQLite connection. */
      close: () => db.close(),
    };
  } catch (error) {
    db.close();
    throw error;
  }
}
