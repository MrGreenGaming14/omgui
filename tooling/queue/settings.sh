set -eu
repo=$(gh api 'repos/{owner}/{repo}' --jq .full_name)
repo_secret=$(gh secret list --repo "$repo" --json name --jq '.[] | select(.name == "QUEUE_TOKEN") | .name')
if [ -n "$repo_secret" ]; then
  echo 'Remove the repository secret QUEUE_TOKEN. It must exist only in the queue environment.' >&2
  exit 1
fi
gh api --method PUT "repos/$repo/environments/queue" --input - <<'JSON'
{"deployment_branch_policy":{"protected_branches":false,"custom_branch_policies":true}}
JSON
gh api --method POST "repos/$repo/environments/queue/deployment-branch-policies" -f name=main -f type=branch
test "$(gh api "repos/$repo/environments/queue/deployment-branch-policies" --jq '.total_count == 1 and .branch_policies[0].type == "branch" and .branch_policies[0].name == "main"')" = true
printf '%s\n' \
  'Open https://github.com/settings/personal-access-tokens/new and name the token QUEUE_TOKEN.' \
  "Select ${repo%/*} as resource owner. Under Only select repositories, select only $repo." \
  'Set an expiration and grant Contents and Pull requests: Read and write. Leave all other permissions at defaults.' \
  'Save QUEUE_TOKEN only in the queue environment, restricted to the main branch. Never use a repository or organization secret.' \
  'Generate the token and paste it at the prompt.'
gh secret set QUEUE_TOKEN --env queue --repo "$repo" </dev/tty
gh api --method POST "repos/$repo/rulesets" --input - <<'JSON'
{
  "name": "Main merge queue",
  "target": "branch",
  "enforcement": "active",
  "conditions": {"ref_name": {"include": ["refs/heads/main"], "exclude": []}},
  "rules": [
    {
      "type": "pull_request",
      "parameters": {
        "dismiss_stale_reviews_on_push": false,
        "require_code_owner_review": false,
        "require_last_push_approval": false,
        "required_approving_review_count": 0,
        "required_review_thread_resolution": false
      }
    },
    {
      "type": "required_status_checks",
      "parameters": {
        "required_status_checks": [{"context": "setup", "integration_id": 15368}],
        "strict_required_status_checks_policy": true
      }
    }
  ]
}
JSON
gh api --method PATCH "repos/$repo" -F allow_merge_commit=true -F allow_auto_merge=false -F delete_branch_on_merge=true
gh label create automerge --repo "$repo" --color 0e8a16 --description 'Merge into a non-main base after CI passes' --force
