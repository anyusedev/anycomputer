#!/usr/bin/env bash
# Make it so that only the `update` workflow can change what people install from
# here. Without it, whoever may push to this repository can, such as an agent
# with your GitHub account. Run it once, as an admin of the repository, with a
# signed-in `gh`. The repository has to be public, and the organization has to
# allow deploy keys.
#
# It makes a key that only the workflow on `main` gets, and a ruleset that lets
# nobody else change `main`. To change something here by hand, turn the ruleset
# off for that moment: Settings, Rules, Rulesets.
set -euo pipefail
repo=anyusedev/homebrew-tap
if gh api "repos/$repo/rulesets" --jq '.[].name' | grep -qx main; then
  echo "The ruleset is there already." >&2
  exit 1
fi
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

ssh-keygen -q -t ed25519 -N '' -C "update workflow" -f "$work/key"
gh repo deploy-key add "$work/key.pub" --repo "$repo" --title "update workflow" --allow-write
gh api -X PUT "repos/$repo/environments/update" --input - >/dev/null \
  <<< '{"deployment_branch_policy": {"protected_branches": false, "custom_branch_policies": true}}'
gh api -X POST "repos/$repo/environments/update/deployment-branch-policies" -f name=main -f type=branch >/dev/null
gh secret set PUSH_KEY --repo "$repo" --env update < "$work/key"
gh api -X POST "repos/$repo/rulesets" --input - >/dev/null <<'JSON'
{
  "name": "main",
  "target": "branch",
  "enforcement": "active",
  "conditions": {"ref_name": {"include": ["~DEFAULT_BRANCH"], "exclude": []}},
  "bypass_actors": [{"actor_type": "DeployKey", "actor_id": null, "bypass_mode": "always"}],
  "rules": [{"type": "update"}, {"type": "deletion"}, {"type": "non_fast_forward"}]
}
JSON
echo "Done. Only the update workflow can change main now."
