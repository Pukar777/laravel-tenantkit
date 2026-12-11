#!/usr/bin/env sh
set -eu

cd "$(dirname "$0")"

host=$(rustc -vV | awk '/^host:/ { print $2 }')

meta=$(cargo metadata --format-version 1 --offline --filter-platform "$host" 2>/dev/null || cargo metadata --format-version 1 --filter-platform "$host")

printf '%s' "$meta" | python3 -c '
import json, os, sys
meta = json.load(sys.stdin)
for pkg in meta["packages"]:
    if pkg["name"] == "laravel-tenantkit":
        docs = os.path.join(os.path.dirname(pkg["manifest_path"]), "docs")
        if os.path.isfile(os.path.join(docs, "documentation.md")):
            print(docs)
            sys.exit(0)
        sys.exit("tenantkit docs not found at " + docs)
sys.exit("tenantkit package not found in cargo metadata; add laravel-tenantkit to Cargo.toml first")
'
