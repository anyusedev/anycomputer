# Instructions for coding agents

## Pull requests

Autofix and automerge are **on** for every pull request an agent opens here,
unless the user says otherwise for that one.

- **Autofix**: after opening a pull request, keep watching it. Fix failing CI,
  merge conflicts and review comments without being asked, until it is merged
  or closed. Fix the cause: never skip or weaken a test to get green.
- **Automerge**: squash-merge it, without asking again, once
  - every job of the `presubmit` workflow has passed on the latest commit
    (a cancelled, skipped or missing job has not passed), and
  - there are no merge conflicts, unresolved review comments or requested
    changes.

`main` has no required checks, so GitHub doesn't enforce the first condition:
check the jobs yourself before merging, and don't rely on GitHub's own
auto-merge to wait for them.
