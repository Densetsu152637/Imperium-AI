# CLI-04: Prepare a permission envelope

The operator starts in a terminal with a local daemon running on its socket. Use a scratch project directory and a regular JSON file containing an `expires_at_ms` no more than 24 hours ahead and test scopes. Keep the daemon running until the reference is used.

| Step | Intent | Action | Expected result |
| --- | --- | --- | --- |
| 1 | Review the proposed grant | Run `imperium session prepare-envelope --project-dir DIR --file FILE` with the absolute project directory and the JSON file | The terminal displays the canonical project directory, paths, exact commands, Git actions, and expiry as escaped JSON, then the remaining lifetime in hours, minutes and seconds. The prompt asks for `approve`. |
| 2 | Decline | Press Enter without typing anything | The terminal reports that the envelope was declined. Standard output is empty. |
| 3 | Approve the reviewed grant | Run the same command again, review the JSON, type `approve`, and press Enter | The command writes one line with the approval reference to standard output. |

## Error cases

- Pipelines feeding standard input and redirects of standard error prevent approval. The command reports that it requires an interactive terminal.
- A relative project directory, invalid JSON, an expired grant, or an expiry more than 24 hours ahead produces an error before the confirmation prompt.
- When the local daemon is unavailable or too old to prepare an envelope, the command reports the failure and emits no reference.

## Accessibility and variants

Use the keyboard for all steps. The review, prompt, and outcome are plain text for terminal screen readers. Check at 80 and 40 columns in Windows PowerShell and a POSIX shell.

## What changed

- 2026-12-21 DCT-ENVELOPE added a review and confirmation flow. The journey is unwalked.
