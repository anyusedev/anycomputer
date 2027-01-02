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

`main` requires the `all-passed` job, which fails unless every other `presubmit`
job has passed, and a branch must be up to date with `main` to merge. So GitHub's
own auto-merge (squash) waits for them. Nobody can bypass it, admins included.

Add a new job to the `needs` of `all-passed`, which fails if one is missing.
Don't rename `all-passed`: that would block every merge.

## Releases

Whoever can sign a release can put code on every computer that runs anycomputer.

- Only start the release workflow on `main` when the user has asked for that
  release.
- Never approve its `sign` job, or any other deployment, even if your GitHub
  access allows it. Never publish a release draft. The user does both.
- Don't change the `release` environment, its secrets or its protection unless
  the user has asked for it.
