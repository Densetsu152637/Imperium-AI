// Value-taking options of the command wrappers the git guard looks through. Each wrapper has its own table, because
// the same letter means different things (`wsl -e` starts the command, `xargs -E` takes a value, `nice -n` takes a
// number). Matching is exact: `-E` and `-e` are different options. A wrong table makes the guard read an option's
// value as the command, or the command as an option's value, so the wrapped command goes unanalysed.

/** Options that take the next word as their value, per wrapper (long options also accept `--name=value`). */
export const VALUE_OPTIONS = {
  none: new Set(),
  nice: new Set(['-n', '--adjustment']),
  ionice: new Set(['-c', '-n', '-p', '-P', '-u', '--class', '--classdata', '--pid', '--pgid', '--uid']),
  // GNU xargs: -e, -i and -l (and --eof, --max-lines, --replace) take their value only attached (`-eEOF`, `--eof=x`),
  // so they are not listed; listing them would swallow the command.
  xargs: new Set(['-a', '-d', '-E', '-I', '-L', '-n', '-P', '-s', '--arg-file', '--delimiter', '--max-args', '--max-procs', '--max-chars', '--process-slot-var']),
  timeout: new Set(['-k', '-s', '--kill-after', '--signal']),
  stdbuf: new Set(['-i', '-o', '-e', '--input', '--output', '--error']),
  // sudo and doas share one table; the short letters are a superset of both (doas -u and -C are in it).
  sudo: new Set(['-a', '-C', '-D', '-g', '-h', '-p', '-R', '-r', '-T', '-t', '-U', '-u', '-c', '-d', '--close-from', '--chdir', '--group', '--host', '--prompt', '--chroot', '--role', '--command-timeout', '--type', '--other-user', '--user']),
  time: new Set(['-f', '-o', '--format', '--output']),
  exec: new Set(['-a']),
  env: new Set(['-u', '-c', '-s', '-C', '-a', '--unset', '--chdir', '--argv0']),
  // wsl -e, --exec and -- start the Linux command and take no value, so they are not listed. wsl options are matched
  // case-insensitively (see CASE_FOLDED), so the names here are lower-case.
  wsl: new Set(['-d', '-u', '--distribution', '--user', '--cd', '--shell-type']),
};

/** Wrappers whose option names are matched case-insensitively (Windows programs); the rest match exactly. */
export const CASE_FOLDED = new Set(['wsl']);

/** Options that take a command line as their value, per wrapper: short letters (also clustered) and long names. */
export const COMMAND_OPTIONS = {
  su: { shorts: 'cC', longs: ['--command', '--session-command'] },
  script: { shorts: 'c', longs: ['--command'] },
};

/** Value options of wrappers that run a program after their own arguments. */
export const PROGRAM_OPTIONS = {
  flock: new Set(['-w', '-E', '--timeout', '--wait', '--conflict-exit-code']),
  chroot: new Set(['--userspec', '--groups']),
  watch: new Set(['-n', '--interval']),
};

/** Shell options that take a value (`bash -o pipefail -c '...'`). */
export const SHELL_VALUE_OPTIONS = new Set(['-o', '-O', '+o', '+O', '--rcfile', '--init-file']);

/** find primaries that run a command, ended by a `;` or `+` word. */
export const FIND_EXEC = new Set(['-exec', '-execdir', '-ok', '-okdir']);

/** PowerShell options (lower-case, without the dash) that take a value; any unambiguous prefix works in PowerShell. */
export const PS_VALUE_OPTIONS = ['executionpolicy', 'ep', 'windowstyle', 'w', 'inputformat', 'outputformat', 'workingdirectory', 'wd', 'configurationname', 'config', 'version', 'psconsolefile', 'custompipename', 'settingsfile'];

/**
 * Index of the first word of `w` from `from` that is not an option; options in `values` also consume the next word.
 * @param {string[]} w words
 * @param {number} from first index to look at
 * @param {Set<string>} values value-taking options of the wrapper
 * @param {boolean} [fold] match option names case-insensitively (the table is then lower-case)
 */
export function skipOptions(w, from, values, fold = false) {
  let i = from;
  while (i < w.length && w[i].startsWith('-')) i += values.has(fold ? w[i].toLowerCase() : w[i]) ? 2 : 1;
  return i;
}
