import { readClaude, readClaudeLive, readGoal, readLeaves } from './doctrine.mjs';
import { readGitHub } from './github.mjs';
import { readLeases, readWaiters } from './hardware.mjs';
import { readImperium } from './imperium.mjs';
import { sourceRecord } from './records.mjs';
import { updateSnapshot } from './snapshot.mjs';
import { err } from '../result.mjs';

const FILE_READERS = {
  leaves: readLeaves, imperium: readImperium,
  leases: readLeases, waiters: readWaiters,
};

function readSource(reader, input, now) {
  try {
    return reader(input, now);
  } catch {
    return err('unreadable');
  }
}

/** Collect bounded observations and publish the session's snapshot. */
export function collect(input, env, { clock = Date.now, launch } = {}) {
  return updateSnapshot(input, async () => {
    const github = readGitHub(input, env, clock, launch);
    const claudeAt = clock();
    const live = readSource(readClaudeLive, input, claudeAt);
    const claudeLiveIds = live.ok ? live.value.value : null;
    const transcripts = readSource(readClaude, { ...input, claudeLiveIds }, claudeAt);
    const files = Object.entries(FILE_READERS).map(([key, reader]) => {
      const now = clock();
      return [key, sourceRecord(readSource(reader, input, now), now)];
    });
    const gh = await github;
    const ghAt = clock();
    const goal = sourceRecord(readSource(readGoal, input, ghAt), ghAt);
    const sources = {
      ...Object.fromEntries([...files, ...Object.entries(gh).map(([key, result]) => [key, sourceRecord(result, ghAt)])]),
      goal,
      claude: sourceRecord(transcripts, claudeAt),
      claudeLive: sourceRecord(live, claudeAt),
    };
    if (input.poolJson) {
      const { readPool } = await import('./pool-read.mjs');
      const pool = readSource(() => readPool(input, env, goal, clock), input, ghAt);
      sources.pool = sourceRecord(pool, clock());
    }
    if (input.backlogJson) {
      const { readBacklogAdvice } = await import('./backlog-read.mjs');
      const backlog = readSource(() => readBacklogAdvice(input, env, sources.queued, clock()), input, clock());
      sources.backlog = sourceRecord(backlog, clock());
    }
    return {
      schema: 'doctrine-pursue-checkin/1', session: input.session, at: clock(), silentAfterMin: input.silentAfterMin,
      backlogThresholds: input.backlogThresholds, sources,
    };
  });
}
