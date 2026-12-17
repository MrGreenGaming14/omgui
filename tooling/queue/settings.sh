set -eu
repo=$(gh api 'repos/{owner}/{repo}' --jq .full_name)
test "$repo" = Security-Society-at-LSU/omgui
printf '%s\n' 'This repository uses the custom queue workflow, not a native GitHub merge queue. Merge main PRs manually after setup passes.' \
  'A writer must apply automerge. Changes to verification inputs require manual merges; sync workflow changes manually.'
repo_secret=$(gh secret list --repo "$repo" --json name --jq '.[] | select(.name == "QUEUE_TOKEN") | .name')
if [ -n "$repo_secret" ]; then
  echo 'Remove the repository secret QUEUE_TOKEN. It must exist only in the queue environment.' >&2
  exit 1
fi
environment="repos/$repo/environments/queue"
existing=$(gh api --paginate "repos/$repo/environments" --jq '.environments[] | select(.name | ascii_downcase == "queue") | .name')
if [ -z "$existing" ]; then
  gh api --method PUT "$environment" --input - <<'JSON'
{"deployment_branch_policy":{"protected_branches":false,"custom_branch_policies":true}}
JSON
fi
if [ "$(gh api "$environment" --jq '.deployment_branch_policy | .custom_branch_policies == true and .protected_branches == false')" != true ]; then
  echo 'Restrict the existing queue environment to selected branches, main only, then rerun. Existing protections were not changed.' >&2
  exit 1
fi
policies="$environment/deployment-branch-policies"
if [ "$(gh api "$policies" --jq .total_count)" = 0 ]; then
  gh api --method POST "$policies" -f name=main -f type=branch
fi
test "$(gh api "$policies" --jq '.total_count == 1 and .branch_policies[0].type == "branch" and .branch_policies[0].name == "main"')" = true
rulesets="repos/$repo/rulesets"
id=$(gh api --paginate "$rulesets?includes_parents=false" --jq '.[] | select(.name == "Main merge queue") | .id')
desired=$(cat <<'JSON'
{
  "name": "Main merge queue",
  "target": "branch",
  "enforcement": "active",
  "conditions": {"ref_name": {"include": ["refs/heads/main"], "exclude": []}},
  "rules": [
    {"type": "deletion"},
    {"type": "non_fast_forward"},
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
)
case "$id" in
  '') printf '%s\n' "$desired" | gh api --method POST "$rulesets" --input - ;;
  *[!0-9]*) echo 'Ambiguous Main merge queue rulesets; inspect them before continuing.' >&2; exit 1 ;;
  *)
    current=$(gh api "$rulesets/$id")
    updated=$(printf '%s\n' "$current" | jq -e --argjson desired "$desired" '
      if .target != $desired.target or .conditions != $desired.conditions then
        error("Existing Main merge queue has different targets; inspect it before continuing.")
      else
        .rules as $rules |
        $desired + {bypass_actors: (.bypass_actors // []), rules: (
          [$rules[] | if .type == "required_status_checks" then
            .parameters.strict_required_status_checks_policy = true |
            .parameters.required_status_checks |= ($desired.rules[-1].parameters.required_status_checks + . | unique_by(.context))
          else . end] +
          [$desired.rules[] | select(.type as $type | all($rules[]; .type != $type))]
        )}
      end')
    printf '%s\n' "$updated" | gh api --method PUT "$rulesets/$id" --input -
    ;;
esac
gh api --method PATCH "repos/$repo" -F allow_merge_commit=true -F allow_auto_merge=false
labels=$(gh label list --repo "$repo" --search automerge --json name --jq '.[] | select(.name == "automerge") | .name')
if [ -z "$labels" ]; then
  gh label create automerge --repo "$repo" --color 0e8a16 --description 'Merge into a non-main base after CI passes'
fi
printf '%s\n' \
  'Open https://github.com/settings/personal-access-tokens/new and name the token QUEUE_TOKEN.' \
  "Select ${repo%/*} as resource owner. Under Only select repositories, select only $repo." \
  'Set an expiration and grant Contents and Pull requests: Read and write. Leave all other permissions at defaults.' \
  'Save QUEUE_TOKEN only in the queue environment, restricted to the main branch. Never use a repository or organization secret.' \
  'Generate the token and paste it at the prompt.'
gh secret set QUEUE_TOKEN --env queue --repo "$repo" </dev/tty
