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
  '(^|[^[:alnum:]_])Color[[:space:]]*::[[:space:]]*(WHITE|BLACK)([^[:alnum:]_]|$)'
  '(^|[^[:alnum:]_])color[[:space:]]*![[:space:]]*\('
)
pattern=$(IFS='|'; echo "${rules[*]}")

theme_paths='^(\./)?crates/(omgui-ui-kit/src|omgui/src/kit)/theme(/|\.rs:)'
style_paths='^(\./)?crates/(omgui-ui-kit/src|omgui/src/kit)/style(/|\.rs:)'
hits=$(grep -rnE --include='*.rs' "$pattern" "${dirs[@]}" | grep -Ev "$theme_paths" || true)
transparent=$(grep -rnE --include='*.rs' '(^|[^[:alnum:]_])Color[[:space:]]*::[[:space:]]*TRANSPARENT([^[:alnum:]_]|$)' "${dirs[@]}" \
  | grep -Ev "$theme_paths|$style_paths" || true)
# A method declaration is not a widget call. Ignore the declaration token,
# not the whole line: a one-line method can still contain a raw widget call.
raw_text_pattern='(^|[^_.[:alnum:]])text[(]'
raw_text=$(grep -rnE --include='*.rs' "$raw_text_pattern" "${dirs[@]}" \
  | grep -Ev '^(\./)?crates/(omgui-ui-kit/src|omgui/src/kit)/' \
  | awk -v call="$raw_text_pattern" '{
      source = $0
      sub(/^[^:]+:[0-9]+:/, "", source)
      gsub(/(^|[^[:alnum:]_])fn[[:space:]]+text[(]/, " fn _text(", source)
      if (source ~ call) print
    }' || true)
# Files named tests.rs and lines marked `// lint:allow` are exempt.
hits=$(printf '%s\n%s\n%s\n' "$hits" "$transparent" "$raw_text" | grep . | grep -Ev '^([^:]*/)?tests\.rs:' | grep -Fv '// lint:allow' | sort -u || true)
count=$(printf '%s' "$hits" | grep -c . || true)

if [[ $count -gt 0 ]]; then
  printf '%s\n' "$hits"
  echo "lint-ui-literals: $count literal(s) outside the theme layer" >&2
  [[ "${LINT_ENFORCE:-0}" == 1 ]] && exit 1
else
  echo "lint-ui-literals: clean"
fi
exit 0
