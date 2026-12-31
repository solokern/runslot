#!/usr/bin/env bash
# Rules that no compiler checks: nothing personal in the repository, short source files, `unsafe`
# in one place, and copies that are the same as the original.
#
# PRIVATE_TERMS may hold more words to look for, separated by `|`. They are matched in any letter
# case and never printed, so the list itself can stay out of the repository.
set -euo pipefail
export LC_ALL=C
cd "$(dirname "$0")/.."

max_lines=500
failed=0

fail() {
  echo "hygiene: $1" >&2
  [[ -z ${2-} ]] || printf '%s\n' "$2" | cut -c1-200 | sed 's/^/    /' >&2
  failed=1
}

# Tracked and new files, without what .gitignore covers.
files=()
while IFS= read -r -d '' file; do
  if [[ -f $file && ! -L $file ]]; then files+=("$file"); fi
done < <(git ls-files -z --cached --others --exclude-standard)

# forbid <what> <pattern> [<allowed>]
forbid() {
  local found
  found=$(grep -InoE -e "$2" -- "${files[@]}" /dev/null || true)
  if [[ -n ${3-} ]]; then found=$(printf '%s\n' "$found" | grep -vE -e "$3" || true); fi
  [[ -z $found ]] || fail "$1" "$found"
}
# Tests and documents use a home folder called `dev` or `user`. Homebrew has one of its own, in the
# release workflow that `dist generate` writes.
forbid "home folder of a real person" '/(Users|home)/[A-Za-z0-9._-]+' ':/(Users/dev2?|home/(dev|user|linuxbrew))$'
forbid "temporary folder of a real computer" '/var/folders/[a-z0-9]{2}/[a-z0-9]{6}'
forbid "email address" '[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}' \
  '(@example\.(com|org)|:(375925959\+solokern@users\.noreply\.github\.com|admin\+bot@axo\.dev))$'
forbid "credential" \
  '-----BEGIN [A-Z ]*PRIVATE KEY|\b(gh[pousr]_|github_pat_|AKIA|xox[abp]-)[A-Za-z0-9_-]{16,}'

if [[ -n ${PRIVATE_TERMS:-} ]]; then
  terms=$(grep -IilE -e "$PRIVATE_TERMS" -- "${files[@]}" /dev/null || true)
  [[ -z $terms ]] || fail "private terms in" "$terms"
fi

for file in "${files[@]}"; do
  [[ $file == *.rs ]] || continue
  lines=$(wc -l <"$file")
  ((lines <= max_lines)) || fail "$file has $((lines)) lines, the limit is $max_lines"
  case $file in
  # `lib.rs` declares the one module that may use it.
  */tests/* | crates/runslot-core/src/sys/* | crates/runslot-core/src/lib.rs) ;;
  *) grep -q '^#!\[forbid(unsafe_code)\]$' "$file" || fail "$file must forbid unsafe code" ;;
  esac
done

cmp -s crates/runslot-cli/assets/v1.output.schema.json schemas/v1.output.schema.json ||
  fail "schemas/v1.output.schema.json differs from the schema that runslot prints"

# Real copies, because links do not survive every checkout. The packages need their own.
for crate in crates/*/; do
  for license in LICENSE-MIT LICENSE-APACHE; do
    if [[ -L $crate$license ]] || ! cmp -s -- "$license" "$crate$license"; then
      fail "$crate$license must be a copy of $license"
    fi
  done
done

((failed == 0)) && echo "hygiene: ${#files[@]} files, all good"
exit "$failed"
