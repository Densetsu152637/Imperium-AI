// Minimal frontmatter reader shared by the host tooling and the Claude-surface snapshot. It reads the flat
// `key: value` lines between the opening and closing `---` fences, which is all agents/*.md and skills/*/SKILL.md use.

/** Parse the frontmatter of a Markdown text into an ordered list of [key, value] pairs; [] when there is none. */
export function parseFrontmatter(text) {
  const lines = text.replace(/\r\n/g, '\n').split('\n');
  if (lines[0] !== '---') return [];
  const end = lines.indexOf('---', 1);
  if (end < 0) return [];
  const pairs = [];
  for (const line of lines.slice(1, end)) {
    const m = line.match(/^([A-Za-z][\w-]*):\s*(.*)$/);
    if (!m) continue;
    let value = m[2].trim();
    if (/^".*"$/.test(value)) value = value.slice(1, -1);
    pairs.push([m[1], value]);
  }
  return pairs;
}

/** The same pairs as an object (the last duplicate key wins). */
export function frontmatterObject(text) {
  return Object.fromEntries(parseFrontmatter(text));
}
