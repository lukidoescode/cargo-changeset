#!/usr/bin/env bash
# Dispatches the publish workflow for each tag pointing at HEAD, in workspace
# dependency order. The cargo-changeset tag additionally dispatches the dist
# (prebuilt binaries) and docker workflows. A 60-second pause is inserted
# between depth tiers so crates.io has time to index each tier before
# dependents are published.
#
# A failed dispatch does not stop the remaining ones. Failures are summarised
# at the end and make the script exit non-zero.
set -euo pipefail

: "${GITHUB_REPOSITORY:?GITHUB_REPOSITORY must be set}"

failures=()

dispatch() {
  local workflow=$1
  local tag=$2

  echo "Dispatching $workflow for $tag"
  if ! gh workflow run "$workflow" --repo "$GITHUB_REPOSITORY" --ref "refs/tags/$tag"; then
    echo "::error::Failed to dispatch $workflow for $tag"
    failures+=("$workflow for $tag")
  fi
}

tags=$(git tag --points-at HEAD)

if [ -z "$tags" ]; then
  echo "No tags point at HEAD, nothing to dispatch."
  exit 0
fi

# Emit "<depth> <crate_name>" lines sorted by depth, derived from the workspace
# dependency graph. Depth 0 = no internal deps; higher = depends on lower tiers.
depth_order=$(cargo metadata --no-deps --format-version 1 | python3 -c "
import json, sys

data = json.load(sys.stdin)
pkgs = data['packages']

deps = {p['name']: [d['name'] for d in p['dependencies'] if d.get('path')] for p in pkgs}
names = [p['name'] for p in pkgs]

depths = {n: 0 for n in names}
for _ in range(len(names)):
    for n in names:
        for d in deps[n]:
            if depths[n] <= depths[d]:
                depths[n] = depths[d] + 1

for name in sorted(names, key=lambda n: (depths[n], n)):
    print(depths[name], name)
")

current_depth=-1

while IFS=" " read -r depth crate; do
  tag=$(echo "$tags" | grep -E "^${crate}@v" || true)
  [ -z "$tag" ] && continue

  if [ "$current_depth" -ge 0 ] && [ "$depth" -gt "$current_depth" ]; then
    echo "Waiting 60s before depth-${depth} tier..."
    sleep 60
  fi
  current_depth=$depth

  echo "Processing $tag (depth=$depth)"
  dispatch publish.yml "$tag"

  if [ "$crate" = "cargo-changeset" ]; then
    dispatch dist.yml "$tag"
    dispatch docker.yml "$tag"
  fi

done <<< "$depth_order"

if [ "${#failures[@]}" -gt 0 ]; then
  echo "::error::${#failures[@]} workflow dispatch(es) failed:"
  for failure in "${failures[@]}"; do
    echo "  - $failure"
  done
  exit 1
fi

echo "All workflow dispatches succeeded."
