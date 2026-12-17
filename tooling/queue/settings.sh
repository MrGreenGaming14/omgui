set -eu
repo=$(gh api 'repos/{owner}/{repo}' --jq .full_name)
test "$repo" = Security-Society-at-LSU/omgui
rulesets="repos/$repo/rulesets"
id=$(gh api --paginate "$rulesets?includes_parents=false" --jq '.[] | select(.name == "Stacked branch checks") | .id')
desired=$(cat <<'JSON'
{
  "name": "Stacked branch checks",
  "target": "branch",
  "enforcement": "active",
  "conditions": {"ref_name": {"include": ["~ALL"], "exclude": ["~DEFAULT_BRANCH"]}},
  "bypass_actors": [{"actor_type": "RepositoryRole", "actor_id": 5, "bypass_mode": "always"}],
  "rules": [{
    "type": "required_status_checks",
    "parameters": {
      "required_status_checks": [{"context": "setup", "integration_id": 15368}],
      "strict_required_status_checks_policy": false
    }
  }]
}
JSON
)
case "$id" in
  '') method=POST ;;
  *[!0-9]*) echo 'Ambiguous Stacked branch checks rulesets; inspect them before continuing.' >&2; exit 1 ;;
  *)
    method=PUT
    rulesets="$rulesets/$id"
    current=$(gh api "$rulesets")
    desired=$(printf '%s\n' "$current" | jq -e --argjson desired "$desired" '
      if .target != $desired.target or .conditions != $desired.conditions then
        error("Existing Stacked branch checks has different targets; inspect it before continuing.")
      else
        .rules as $rules |
        $desired + {rules: ([$rules[] | select(.type != "required_status_checks")] + $desired.rules)} |
        .rules[-1].parameters.required_status_checks |=
          (. + [$rules[] | select(.type == "required_status_checks") | .parameters.required_status_checks[]] | unique_by(.context))
      end')
    ;;
esac
printf '%s\n' "$desired" | gh api --method "$method" "$rulesets" --input -
gh api --method PATCH "repos/$repo" -F allow_auto_merge=true
environment=$(gh api --paginate "repos/$repo/environments" --jq '.environments[] | select(.name | ascii_downcase == "queue") | .name')
if [ -n "$environment" ]; then
  gh api --method DELETE "repos/$repo/environments/$environment"
fi
label=$(gh api --paginate "repos/$repo/labels" --jq '.[] | select(.name | ascii_downcase == ("auto" + "merge")) | .name')
if [ -n "$label" ]; then
  gh api --method DELETE "repos/$repo/labels/$label"
fi
