const TARGET_BYTES = 2400;
const TOKEN_BOUNDARY_WINDOW_BYTES = 256;
const EXCERPT_MARKER = '\n... omitted ...\n';

/**
 * Splits text into exact, line-aware UTF-8 bounded pieces.
 *
 * Normal lines stay together when they fit. Long lines split only between
 * Unicode code points; `start` and `end` remain 1-based inclusive line numbers.
 *
 * @param {string} text Source text to split.
 * @returns {Array<{part: number, start: number, end: number, text: string}>} Ordered source pieces; empty input returns an empty array.
 */
export function chunkText(text) {
  if (typeof text !== 'string' || text.length === 0) return [];

  const chunks = [];
  let buffer = '';
  let bufferBytes = 0;
  let bufferStartLine = 1;
  let line = 1;

  const flush = () => {
    if (buffer.length === 0) return;
    const newlineCount = (buffer.match(/\n/g) ?? []).length;
    const endLine = bufferStartLine + newlineCount - (buffer.endsWith('\n') ? 1 : 0);
    chunks.push({
      part: chunks.length,
      start: bufferStartLine,
      end: endLine,
      text: buffer,
    });
    bufferStartLine += newlineCount;
    buffer = '';
    bufferBytes = 0;
  };

  const append = (piece, bytes) => {
    if (buffer.length === 0) bufferStartLine = line;
    buffer += piece;
    bufferBytes += bytes;
  };

  let offset = 0;
  while (offset < text.length) {
    const newlineAt = text.indexOf('\n', offset);
    const end = newlineAt < 0 ? text.length : newlineAt + 1;
    const sourceLine = text.slice(offset, end);
    const sourceLineBytes = Buffer.byteLength(sourceLine, 'utf8');

    if (sourceLineBytes <= TARGET_BYTES) {
      if (bufferBytes + sourceLineBytes > TARGET_BYTES) flush();
      append(sourceLine, sourceLineBytes);
    } else {
      if (bufferBytes > 0) flush();
      let pieceStart = 0;
      while (pieceStart < sourceLine.length) {
        const piece = nextLinePiece(sourceLine, pieceStart);
        append(sourceLine.slice(pieceStart, piece.end), piece.bytes);
        flush();
        pieceStart = piece.end;
      }
    }

    if (sourceLine.endsWith('\n')) line += 1;
    offset = end;
  }

  flush();
  return chunks;
}

function nextLinePiece(text, start) {
  let end = start;
  let bytes = 0;
  let preferredEnd = start;
  let preferredBytes = 0;
  let preferredPriority = 0;

  while (end < text.length) {
    const codePoint = String.fromCodePoint(text.codePointAt(end));
    const codePointBytes = Buffer.byteLength(codePoint, 'utf8');
    if (bytes + codePointBytes > TARGET_BYTES) break;

    end += codePoint.length;
    bytes += codePointBytes;
    const priority = tokenBoundaryPriority(codePoint);
    if (
      bytes >= TARGET_BYTES - TOKEN_BOUNDARY_WINDOW_BYTES
      && priority >= preferredPriority
      && priority > 0
    ) {
      preferredEnd = end;
      preferredBytes = bytes;
      preferredPriority = priority;
    }
  }

  if (end === text.length) return { end, bytes };
  if (preferredEnd > start) return { end: preferredEnd, bytes: preferredBytes };
  return { end, bytes };
}

function tokenBoundaryPriority(codePoint) {
  if (/[\p{L}\p{M}\p{N}_$]/u.test(codePoint)) return 0;
  return /\s/u.test(codePoint) ? 2 : 1;
}

/**
 * Returns a UTF-8 bounded head-and-tail excerpt of text.
 *
 * @param {string} text Source text.
 * @param {number} byteLimit Maximum UTF-8 byte length of the returned string.
 * @returns {string} Original text when it fits, otherwise a bounded excerpt with an omission marker.
 */
export function excerpt(text, byteLimit) {
  if (typeof text !== 'string' || !Number.isFinite(byteLimit) || byteLimit <= 0) return '';
  const limit = Math.floor(byteLimit);
  if (Buffer.byteLength(text, 'utf8') <= limit) return text;

  const markerBytes = Buffer.byteLength(EXCERPT_MARKER, 'utf8');
  if (limit <= markerBytes) return takeHead(EXCERPT_MARKER, limit).text;

  const availableBytes = limit - markerBytes;
  const head = takeHead(text, Math.ceil(availableBytes / 2));
  const tail = takeTail(text, availableBytes - head.bytes);
  return `${head.text}${EXCERPT_MARKER}${tail.text}`;
}

function takeHead(text, byteLimit) {
  let result = '';
  let bytes = 0;
  for (const codePoint of text) {
    const nextBytes = Buffer.byteLength(codePoint, 'utf8');
    if (bytes + nextBytes > byteLimit) break;
    result += codePoint;
    bytes += nextBytes;
  }
  return { text: result, bytes };
}

function takeTail(text, byteLimit) {
  const codePoints = Array.from(text);
  let result = '';
  let bytes = 0;
  for (let index = codePoints.length - 1; index >= 0; index -= 1) {
    const codePoint = codePoints[index];
    const nextBytes = Buffer.byteLength(codePoint, 'utf8');
    if (bytes + nextBytes > byteLimit) break;
    result = codePoint + result;
    bytes += nextBytes;
  }
  return { text: result, bytes };
}
