#!/bin/sh
# A créé `regardcode.db` avec un vrai binaire à l'extracteur 2 (commit 7f8055f), qui prend le
# premier `const` local d'une fonction exportée pour une constante de premier niveau :
#   tests/fixtures/extractor2/generate.sh /chemin/vers/regardcode
set -eu
here=$(cd "$(dirname "$0")" && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
export PATH="$here/..:$PATH" GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
cp -r "$here/project" "$tmp/repo"
cd "$tmp/repo"
git init -q -b main
"$1" analyze
cp .git/regardcode/regardcode.db "$here/regardcode.db"
