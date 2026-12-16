set -eu
repo=$(gh api 'repos/{owner}/{repo}' --jq .full_name)
printf '%s\n' \
  'Open https://github.com/settings/personal-access-tokens/new and name the token QUEUE_TOKEN.' \
  "Select ${repo%/*} as resource owner. Under Only select repositories, select only $repo." \
  'Set an expiration and grant Contents and Pull requests: Read and write. Leave all other permissions at defaults.' \
  'Generate the token and paste it at the prompt to save it as the QUEUE_TOKEN Actions secret.'
gh secret set QUEUE_TOKEN --repo "$repo" </dev/tty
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
