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

The `presubmit` jobs are required checks on `main`, and a branch must be up to
date with `main` to merge, so GitHub's own auto-merge (squash) waits for them.
Two gaps to cover yourself:

- A job you add or rename in `presubmit.yml` isn't required until the branch
  protection for `main` lists its new name. Check that job before merging, and
  ask the user to update the list. A renamed job blocks every merge until then.
- Admins can bypass the checks. Never use that to merge past one.
