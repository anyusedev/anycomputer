# Instructions for coding agents

What is on `main` here runs on the computer of everyone who installs anycomputer
with Homebrew.

- Don't change the version or checksum by hand. The `update` workflow does, once
  it has checked the signatures of a release that the user published.
- Only the workflow's key can push to `main`. To change anything else, open a
  pull request. The user merges it, and has to lift the ruleset for that. Never
  do that yourself, and don't touch the key or the `update` environment, unless
  the user has asked for it.
- `scripts/get-minisign.sh` is from
  [anycomputer](https://github.com/anyusedev/anycomputer/tree/main/scripts), and
  `scripts/update-keys.pub` has to have the same keys as there. Until it has,
  the workflow fails.
