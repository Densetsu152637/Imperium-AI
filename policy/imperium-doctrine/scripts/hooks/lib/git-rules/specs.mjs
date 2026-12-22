// Option tables and the generic option scanner of the git guard: long names per subcommand (for prefix
// resolution) and the per-subcommand option specs.

// Long options per command (from `git <cmd> -h`, git 2.39). Git accepts any unambiguous prefix of a long
// option, and --no-<x> for most options, so keys are resolved against this list before the rules look at them.
const LONG_NAMES = {
  commit: 'ahead-behind all allow-empty allow-empty-message amend author branch cleanup date dry-run edit file fixup gpg-sign include interactive long message no-post-rewrite no-verify null only patch pathspec-file-nul pathspec-from-file porcelain quiet reedit-message reset-author reuse-message short signoff squash status template trailer untracked-files verbose',
  push: 'all atomic delete dry-run exec follow-tags force force-if-includes force-with-lease ipv4 ipv6 mirror no-verify porcelain progress prune push-option quiet receive-pack recurse-submodules repo set-upstream signed tags thin verbose',
  merge: 'abort allow-unrelated-histories autostash cleanup commit continue edit ff ff-only file gpg-sign into-name log message no-verify overwrite-ignore progress quiet quit rerere-autoupdate signoff squash stat strategy strategy-option summary verbose verify-signatures',
  rebase: 'abort apply autosquash autostash committer-date-is-author-date continue edit-todo empty exec force-rebase fork-point gpg-sign ignore-whitespace interactive keep-base merge no-ff no-stat no-verify onto quiet quit reapply-cherry-picks rebase-merges rerere-autoupdate reschedule-failed-exec reset-author-date root show-current-patch signoff skip strategy strategy-option update-refs verbose whitespace',
  pull: 'all allow-unrelated-histories append autostash cleanup commit deepen depth dry-run edit ff ff-only force gpg-sign ipv4 ipv6 jobs keep log negotiation-tip progress prune quiet rebase recurse-submodules refmap server-option set-upstream shallow-exclude shallow-since show-forced-updates signoff squash stat strategy strategy-option tags unshallow update-shallow upload-pack verbose verify verify-signatures',
  // git am has no --no-verify in git 2.39; newer versions do, so it is listed to be guarded early.
  am: 'abort allow-empty committer-date-is-author-date continue directory empty exclude gpg-sign ignore-date ignore-space-change ignore-whitespace include interactive keep keep-cr keep-non-patch message-id no-verify patch-format quiet quit quoted-cr reject rerere-autoupdate resolved resolvemsg scissors show-current-patch signoff skip utf8 whitespace',
  reset: 'hard intent-to-add keep merge mixed no-refresh patch pathspec-file-nul pathspec-from-file quiet recurse-submodules soft stdin',
};

function makeResolver(list) {
  const names = new Set();
  for (const x of list.split(' ')) {
    names.add(x);
    names.add(x.startsWith('no-') ? x.slice(3) : `no-${x}`);
  }
  const all = [...names];
  return (key) => {
    if (names.has(key)) return key;
    const c = key ? all.filter((n) => n.startsWith(key)) : [];
    return c.length === 1 ? c[0] : key;
  };
}
const RESOLVERS = Object.fromEntries(Object.entries(LONG_NAMES).map(([k, v]) => [k, makeResolver(v)]));

/**
 * Generic option scanner. spec: { resolve, shortValue: 'abc' (take a value), shortOptional: 'uS' (value only
 * attached), longValue: Set of full names }. `longs` holds resolved names, `rawLongs` the keys as typed.
 */
export function scanOptions(args, spec) {
  const longs = [];
  const rawLongs = [];
  const shorts = new Set();
  const positionals = [];
  let afterDD = false;
  for (let k = 0; k < args.length; k++) {
    const a = args[k];
    if (afterDD) {
      positionals.push(a);
    } else if (a === '--') {
      afterDD = true;
    } else if (a.startsWith('--')) {
      const body = a.slice(2);
      const eq = body.indexOf('=');
      const key = eq >= 0 ? body.slice(0, eq) : body;
      const full = spec.resolve ? spec.resolve(key) : key;
      longs.push(full);
      rawLongs.push(key);
      if (eq < 0 && spec.longValue?.has(full)) k++;
    } else if (a.startsWith('-') && a.length > 1) {
      for (let j = 1; j < a.length; j++) {
        const ch = a[j];
        shorts.add(ch);
        if (spec.shortOptional?.includes(ch)) break;
        if (spec.shortValue?.includes(ch)) {
          if (j === a.length - 1) k++;
          break;
        }
      }
    } else {
      positionals.push(a);
    }
  }
  return { longs, rawLongs, shorts, positionals };
}

/** Whether the scanned options include the long option `full` (a resolved name). */
export const hasLong = (o, full) => o.longs.includes(full);

/** Option spec of `git push` for scanOptions. */
export const PUSH_SPEC = { resolve: RESOLVERS.push, shortValue: 'o', longValue: new Set(['repo', 'receive-pack', 'exec', 'push-option']) };
/** Option spec of `git commit` for scanOptions. */
export const COMMIT_SPEC = {
  resolve: RESOLVERS.commit,
  shortValue: 'mFCct',
  shortOptional: 'uS',
  longValue: new Set(['message', 'file', 'reuse-message', 'reedit-message', 'template', 'author', 'date', 'cleanup', 'trailer', 'pathspec-from-file', 'fixup', 'squash']),
};
/** Option spec of `git merge` for scanOptions. */
export const MERGE_SPEC = { resolve: RESOLVERS.merge, shortOptional: 'S', shortValue: 'mFsX', longValue: new Set(['message', 'file', 'strategy', 'strategy-option', 'into-name', 'cleanup']) };
/** Option spec of `git rebase` for scanOptions. */
export const REBASE_SPEC = { resolve: RESOLVERS.rebase, shortOptional: 'SC', shortValue: 'sXx', longValue: new Set(['onto', 'exec', 'strategy', 'strategy-option', 'empty', 'whitespace']) };
/** Option spec of `git pull` for scanOptions. */
export const PULL_SPEC = {
  resolve: RESOLVERS.pull,
  shortOptional: 'S',
  shortValue: 'sXjo',
  longValue: new Set(['strategy', 'strategy-option', 'depth', 'deepen', 'jobs', 'server-option', 'upload-pack', 'refmap', 'shallow-since', 'shallow-exclude', 'negotiation-tip', 'cleanup']),
};
/** Option spec of `git am` for scanOptions. */
export const AM_SPEC = { resolve: RESOLVERS.am, shortOptional: 'SCp', shortValue: '', longValue: new Set(['directory', 'exclude', 'include', 'whitespace', 'patch-format', 'resolvemsg', 'empty']) };
/** Option spec of `git reset` for scanOptions. */
export const RESET_SPEC = { resolve: RESOLVERS.reset, shortValue: '', longValue: new Set(['pathspec-from-file']) };
