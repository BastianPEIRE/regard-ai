#!/bin/sh
# A créé `regardcode.db` avec un vrai binaire au schéma 1 (commit abb237b), sur les états
# `first` puis `second`. À ne relancer qu'avec un binaire de cette version :
#   tests/fixtures/v1/generate.sh /chemin/vers/regardcode
set -eu
here=$(cd "$(dirname "$0")" && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/repo" "$tmp/fake"
cat > "$tmp/fake/output" <<'JSON'
{"kind":"dead-code","findings":[{"rule":"unused-export","finding_id":"dc1:LIMIT","location":{"path":"src/config.ts","line":1},"details":{"export_name":"LIMIT"}}]}
JSON
export PATH="$here/..:$PATH" GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
cd "$tmp/repo"
git init -q -b main
for state in first second; do
    cp -r "$here/$state/." .
    "$1" analyze --agent "$state"
done
cp .git/regardcode/regardcode.db "$here/regardcode.db"
