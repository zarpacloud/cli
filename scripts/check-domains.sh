#!/usr/bin/env bash
# Fails when a retired domain name is still referenced: the web and console
# moved from zarpa.sh to zarpa.run and customer content from
# zarpausercontent.com (and the zarpa-usercontent placeholders) to onzarpa.com.
# Skipped: design notes under docs/plans (they keep the history).
# Uses git grep (tracked and untracked files, .gitignore honoured) so it also
# runs where ripgrep is not installed. Pass a revision (e.g. HEAD) to scan a
# commit instead of the working tree.
set -euo pipefail
cd "$(dirname "$0")/.."
pattern='zarpa\.sh([^A-Za-z0-9_]|$)|zarpausercontent|zarpa-usercontent'
excludes=(':!docs/plans' ':!scripts/check-domains.sh')
if [ "$#" -gt 0 ]; then
  hits=$(git grep -nIiE "$pattern" "$1" -- . "${excludes[@]}" || true)
else
  hits=$(git grep -nIiE --untracked "$pattern" -- . "${excludes[@]}" || true)
fi
if [ -n "$hits" ]; then
  printf '%s\n' "$hits"
  echo "check-domains: $(printf '%s\n' "$hits" | wc -l) line(s) still use a retired domain" >&2
  exit 1
fi
echo "check-domains: ok"
