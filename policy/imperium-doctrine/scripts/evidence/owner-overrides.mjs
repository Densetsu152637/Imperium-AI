import { readFile } from 'node:fs/promises';
import { isDocumentation } from '../hooks/lib/owner-overrides.mjs';

const writerRoles = new Set(['implementer', 'tester', 'local-fixer']);
const editTools = new Set(['Edit', 'Write']);
const isLabel = (value) => typeof value === 'string' && value.trim().length > 0;

function validEdit(edit) {
  return isLabel(edit?.role) && isLabel(edit.tool) && isLabel(edit.path)
    && ['applied', 'denied', 'failed'].includes(edit.outcome);
}

function validWriter(writer) {
  return isLabel(writer?.id) && isLabel(writer.repo) && writerRoles.has(writer.role)
    && Number.isSafeInteger(writer.start) && Number.isSafeInteger(writer.end)
    && writer.start < writer.end;
}

function report(input) {
  if (input?.kind !== 'synthetic' || !Array.isArray(input.edits) || !Array.isArray(input.writers)
    || !input.edits.every(validEdit) || !input.writers.every(validWriter)) {
    return { error: 'Expected synthetic input with valid edits and writer intervals.' };
  }

  const rootCodeEdits = input.edits.filter((edit) =>
    edit.role === 'root' && editTools.has(edit.tool) && !isDocumentation(edit.path));
  const sameRepoWriterPairs = input.writers.reduce((count, writer, index) =>
    count + input.writers.slice(index + 1).filter((other) =>
      writer.id !== other.id && writer.repo === other.repo
      && writer.start < other.end && other.start < writer.end).length, 0);

  return {
    actual: { status: 'unverified', rootCodeEditAttempts: null, sameRepoWriterPairs: null },
    synthetic: {
      editRecords: input.edits.length,
      writerIntervals: input.writers.length,
      rootCodeEditAttempts: rootCodeEdits.length,
      appliedRootCodeEdits: rootCodeEdits.filter((edit) => edit.outcome === 'applied').length,
      sameRepoWriterPairs,
    },
  };
}

async function main(args) {
  if (args.length !== 1) {
    return { error: 'Usage: node scripts/evidence/owner-overrides.mjs <synthetic-input.json>' };
  }
  try {
    return report(JSON.parse(await readFile(args[0], 'utf8')));
  } catch {
    return { error: 'Could not read or parse the supplied JSON file.' };
  }
}

const result = await main(process.argv.slice(2));
if (result.error) {
  console.error(result.error);
  process.exitCode = 1;
} else {
  console.log(JSON.stringify(result, null, 2));
}
