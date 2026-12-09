#!/usr/bin/env bash
# Fails when a retired domain name is still referenced. Since Dec 2026 the web
# and console live on zarpa.sh (console at zarpa.sh/console), the staff panel on
# internal.zarpa.sh, and zarpa.run keeps only the API and machine hosts; its
# apex only redirects. Retired: the console on zarpa.run (zarpa.run/console),
# the panel on internal.zarpa.run, people-facing mailboxes @zarpa.run (moved to
# @zarpa.sh), and the old user-content names zarpausercontent.com /
# zarpa-usercontent, and the sites./fn. subdomains of onzarpa.com (sites now
# live on <label>.onzarpa.com, function hosts on <label>.zarpacloud.com).
# Skipped: design notes under docs/plans (they keep the history).
# Uses git grep (tracked and untracked files, .gitignore honoured) so it also
# runs where ripgrep is not installed. Pass a revision (e.g. HEAD) to scan a
# commit instead of the working tree.
set -euo pipefail
cd "$(dirname "$0")/.."
pattern='zarpausercontent|zarpa-usercontent|internal\.zarpa\.run|(^|[^A-Za-z0-9_.-])zarpa\.run/console|(ops|soporte|support|security|abuse|trust|cobros|avisos|hola|contacto)@zarpa\.run|(^|[^A-Za-z0-9_-])(sites|fn)\.(staging\.)?onzarpa\.com'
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
