#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"

if [[ $# -gt 0 ]]; then
  dirs=("$@")
else
  dirs=()
  for d in crates/omgui-ui-*/ crates/omgui/; do [[ -d $d ]] && dirs+=("${d%/}"); done
fi

rules=(
  'Color::from_rgb'
  '([^>] |[(\[])Color \{'
  'extended_palette\(\)'
  '\.size\([0-9]'
  '\.padding\(\[?[0-9]'
  '\.spacing\([0-9]'
  'Length::Fixed\([0-9]'
)
pattern=$(IFS='|'; echo "${rules[*]}")

hits=$(grep -rnE --include='*.rs' "$pattern" "${dirs[@]}" | grep -Ev '^crates/(omgui-ui-kit/src|omgui/src/kit)/theme' || true)
raw_text=$(grep -rnE --include='*.rs' '(^|[^_.a-z])text\(' "${dirs[@]}" | grep -Ev '^crates/(omgui-ui-kit/src|omgui/src/kit)/' || true)
hits=$(printf '%s\n%s\n' "$hits" "$raw_text" | grep . || true)
count=$(printf '%s' "$hits" | grep -c . || true)

if [[ $count -gt 0 ]]; then
  printf '%s\n' "$hits"
  echo "lint-ui-literals: $count literal(s) outside the theme layer" >&2
  [[ "${LINT_ENFORCE:-0}" == 1 ]] && exit 1
else
  echo "lint-ui-literals: clean"
fi
exit 0
