const PORTER_TABLE = 'context_fts_porter';
const TRIGRAM_TABLE = 'context_fts_trigram';
const MAX_QUERY_LENGTH = 512;
const MAX_QUERY_TERMS = 32;
const MAX_CANDIDATES = 128;
const RRF_OFFSET = 60;

/** Create the two indexes on the open SQLite database. SQLite failures propagate to the store. */
export function createIndex(db) {
  db.exec(
    "CREATE VIRTUAL TABLE IF NOT EXISTS " + PORTER_TABLE + " USING fts5(text, tokenize='porter unicode61');" +
    "CREATE VIRTUAL TABLE IF NOT EXISTS " + TRIGRAM_TABLE + " USING fts5(text, tokenize='trigram');"
  );
  const { version } = db.prepare('SELECT sqlite_version() AS version').get();
  const [major, minor] = version.split('.').map(Number);
  if (major > 3 || (major === 3 && minor >= 42)) {
    db.exec(
      "INSERT INTO " + PORTER_TABLE + "(" + PORTER_TABLE + ", rank) VALUES('secure-delete', 1);" +
      "INSERT INTO " + TRIGRAM_TABLE + "(" + TRIGRAM_TABLE + ", rank) VALUES('secure-delete', 1);"
    );
  }
}

/** Index a chunk by SQLite rowid inside the caller's write transaction. SQLite failures propagate. */
export function indexChunk(db, rowid, text) {
  db.prepare('INSERT INTO ' + PORTER_TABLE + '(rowid, text) VALUES (?, ?)').run(rowid, text);
  db.prepare('INSERT INTO ' + TRIGRAM_TABLE + '(rowid, text) VALUES (?, ?)').run(rowid, text);
}

/** Remove a rowid from both indexes inside the caller's write transaction. SQLite failures propagate. */
export function deleteChunk(db, rowid) {
  db.prepare('DELETE FROM ' + PORTER_TABLE + ' WHERE rowid = ?').run(rowid);
  db.prepare('DELETE FROM ' + TRIGRAM_TABLE + ' WHERE rowid = ?').run(rowid);
}

function quotePhrase(text) {
  return '"' + text.replaceAll('"', '""') + '"';
}

function matchRows(db, table, expression, cutoff) {
  // Table names are private constants. Search terms and the optional retention cutoff are bound.
  const sourceJoin = cutoff === undefined ? '' :
    ' JOIN chunks ON chunks.rowid = ' + table + '.rowid JOIN sources ON sources.id = chunks.source_id';
  const liveFilter = cutoff === undefined ? '' : ' AND sources.time > ?';
  const statement = db.prepare(
    'SELECT ' + table + '.rowid FROM ' + table + sourceJoin +
    ' WHERE ' + table + ' MATCH ?' + liveFilter +
    ' ORDER BY bm25(' + table + '), ' + table + '.rowid LIMIT ?'
  );
  const parameters = cutoff === undefined ? [expression, MAX_CANDIDATES] : [expression, cutoff, MAX_CANDIDATES];
  return statement.all(...parameters);
}

function fuseRanks(lists, limit) {
  const scores = new Map();
  for (const rows of lists) {
    rows.forEach(({ rowid }, index) => {
      scores.set(rowid, (scores.get(rowid) ?? 0) + 1 / (RRF_OFFSET + index + 1));
    });
  }
  return Array.from(scores, ([rowid, score]) => ({ rowid, score }))
    .toSorted((left, right) => right.score - left.score || left.rowid - right.rowid)
    .slice(0, limit);
}

/**
 * Return up to limit rowids by descending fused BM25 rank. An optional cutoff in milliseconds
 * excludes sources at or before that time before capping either index's candidates.
 * Empty, punctuation-only, oversized or invalid queries return []; SQLite failures propagate.
 */
export function rank(db, query, limit, cutoff) {
  if (typeof query !== 'string' || query.length > MAX_QUERY_LENGTH || !Number.isSafeInteger(limit) || limit < 1) {
    return [];
  }
  if (cutoff !== undefined && !Number.isSafeInteger(cutoff)) return [];

  // NUL terminates an FTS expression. Treat it and other controls as separators.
  const literal = query.replace(/[\u0000-\u001f\u007f]/gu, ' ').trim();
  const terms = literal.split(/\s+/u).filter((term) => /[\p{L}\p{N}]/u.test(term));
  if (!terms.length || terms.length > MAX_QUERY_TERMS) return [];

  const porter = matchRows(db, PORTER_TABLE, terms.map(quotePhrase).join(' AND '), cutoff);
  const trigram = Array.from(literal).length >= 3
    ? matchRows(db, TRIGRAM_TABLE, quotePhrase(literal), cutoff)
    : [];

  return fuseRanks([porter, trigram], limit);
}
