#!/usr/bin/env bash
# Tests dispatch-publish.sh against a synthetic Cargo workspace whose crate
# names and dependency tiers mirror the real workspace. `gh` and `sleep` are
# replaced by stubs that record their invocations, so nothing is dispatched.
#
# Requires git, cargo and python3 on PATH. Temporary files go to $TMPDIR.
set -euo pipefail

script_dir=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
script_under_test="$script_dir/dispatch-publish.sh"
repository="example-owner/example-repo"

work_dir=$(mktemp -d "${TMPDIR:-/tmp}/dispatch-publish-test.XXXXXX")
trap 'rm -rf "$work_dir"' EXIT

stub_dir="$work_dir/stubs"
stub_log="$work_dir/stub.log"
mkdir -p "$stub_dir"

cat > "$stub_dir/gh" <<'EOF'
#!/usr/bin/env bash
echo "gh $*" >> "$STUB_LOG"
while IFS= read -r pattern; do
  if [ -n "$pattern" ] && [[ "gh $*" == *"$pattern"* ]]; then
    echo "stub gh: simulated failure" >&2
    exit 1
  fi
done <<< "${GH_STUB_FAIL_MATCH:-}"
EOF

cat > "$stub_dir/sleep" <<'EOF'
#!/usr/bin/env bash
echo "sleep $*" >> "$STUB_LOG"
EOF

chmod +x "$stub_dir/gh" "$stub_dir/sleep"

export STUB_LOG="$stub_log"
export GIT_AUTHOR_NAME="Test" GIT_AUTHOR_EMAIL="test@example.com"
export GIT_COMMITTER_NAME="Test" GIT_COMMITTER_EMAIL="test@example.com"
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null

failed_assertions=0
current_case=""

fail() {
  echo "  FAIL [$current_case]: $1"
  failed_assertions=$((failed_assertions + 1))
}

assert_equals() {
  local description=$1 expected=$2 actual=$3
  if [ "$expected" != "$actual" ]; then
    fail "$description"
    diff <(echo "$expected") <(echo "$actual") | sed 's/^/    /' || true
  fi
}

assert_contains() {
  local description=$1 needle=$2 haystack=$3
  if [[ "$haystack" != *"$needle"* ]]; then
    fail "$description (missing: $needle)"
  fi
}

count_lines() {
  local pattern=$1
  grep -cF -- "$pattern" "$stub_log" || true
}

write_crate() {
  local repo=$1 name=$2
  shift 2
  mkdir -p "$repo/crates/$name/src"
  {
    printf '[package]\nname = "%s"\nversion = "0.1.0"\nedition = "2021"\n\n[dependencies]\n' "$name"
    for dependency in "$@"; do
      printf '%s = { path = "../%s" }\n' "$dependency" "$dependency"
    done
  } > "$repo/crates/$name/Cargo.toml"
  touch "$repo/crates/$name/src/lib.rs"
}

# Tiers: 0 = changeset-core; 1 = changeset-parse, changeset-version;
# 2 = changeset-operations; 3 = cargo-changeset.
create_workspace_repo() {
  local repo=$1
  mkdir -p "$repo"
  printf '[workspace]\nmembers = ["crates/*"]\nresolver = "2"\n' > "$repo/Cargo.toml"
  write_crate "$repo" changeset-core
  write_crate "$repo" changeset-parse changeset-core
  write_crate "$repo" changeset-version changeset-core
  write_crate "$repo" changeset-operations changeset-parse changeset-version
  write_crate "$repo" cargo-changeset changeset-operations changeset-core
  git -C "$repo" init --quiet --initial-branch=main
  git -C "$repo" add -A
  git -C "$repo" commit --quiet -m "Initial commit"
  git -C "$repo" tag -a "changeset-core@v0.0.1" -m "older release"
  git -C "$repo" commit --quiet --allow-empty -m "Release"
}

tag_head() {
  local repo=$1
  shift
  for tag in "$@"; do
    git -C "$repo" tag -a "$tag" -m "$tag"
  done
}

run_script() {
  local repo=$1
  : > "$stub_log"
  set +e
  script_output=$(cd "$repo" && PATH="$stub_dir:$PATH" GITHUB_REPOSITORY="$repository" bash "$script_under_test" 2>&1)
  script_exit=$?
  set -e
  stub_calls=$(cat "$stub_log")
}

dispatch_line() {
  echo "gh workflow run $1 --repo $repository --ref refs/tags/$2"
}

all_tags=(
  "cargo-changeset@v0.1.8"
  "changeset-core@v0.0.5"
  "changeset-operations@v0.2.2"
  "changeset-parse@v0.0.5"
  "changeset-version@v0.0.5"
)

expected_full_release=$(cat <<EOF
$(dispatch_line publish.yml changeset-core@v0.0.5)
sleep 60
$(dispatch_line publish.yml changeset-parse@v0.0.5)
$(dispatch_line publish.yml changeset-version@v0.0.5)
sleep 60
$(dispatch_line publish.yml changeset-operations@v0.2.2)
sleep 60
$(dispatch_line publish.yml cargo-changeset@v0.1.8)
$(dispatch_line dist.yml cargo-changeset@v0.1.8)
$(dispatch_line docker.yml cargo-changeset@v0.1.8)
EOF
)

current_case="dispatches all tags in dependency order"
repo="$work_dir/full-release"
create_workspace_repo "$repo"
tag_head "$repo" "${all_tags[@]}"
run_script "$repo"
assert_equals "exit code" 0 "$script_exit"
assert_equals "dispatch sequence" "$expected_full_release" "$stub_calls"
for tag in "${all_tags[@]}"; do
  assert_equals "publish dispatched once for $tag" 1 "$(count_lines "$(dispatch_line publish.yml "$tag")")"
done
assert_equals "dist dispatched exactly once" 1 "$(count_lines "workflow run dist.yml")"
assert_equals "docker dispatched exactly once" 1 "$(count_lines "workflow run docker.yml")"
assert_equals "dist dispatched for cargo-changeset tag" 1 "$(count_lines "$(dispatch_line dist.yml cargo-changeset@v0.1.8)")"
assert_equals "docker dispatched for cargo-changeset tag" 1 "$(count_lines "$(dispatch_line docker.yml cargo-changeset@v0.1.8)")"
assert_equals "older tag not dispatched" 0 "$(count_lines "changeset-core@v0.0.1")"

current_case="failed dispatch does not stop later dispatches"
repo="$work_dir/failing-dispatch"
create_workspace_repo "$repo"
tag_head "$repo" "${all_tags[@]}"
GH_STUB_FAIL_MATCH="$(dispatch_line publish.yml changeset-parse@v0.0.5)
$(dispatch_line dist.yml cargo-changeset@v0.1.8)"
export GH_STUB_FAIL_MATCH
run_script "$repo"
unset GH_STUB_FAIL_MATCH
assert_equals "exit code" 1 "$script_exit"
assert_equals "dispatch sequence" "$expected_full_release" "$stub_calls"
assert_contains "summary names failed publish" "publish.yml for changeset-parse@v0.0.5" "$script_output"
assert_contains "summary names failed dist" "dist.yml for cargo-changeset@v0.1.8" "$script_output"
assert_contains "summary counts failures" "2 workflow dispatch(es) failed" "$script_output"

current_case="partial release skips untagged tiers without leading pause"
repo="$work_dir/partial-release"
create_workspace_repo "$repo"
tag_head "$repo" "changeset-operations@v0.2.2" "cargo-changeset@v0.1.8"
run_script "$repo"
assert_equals "exit code" 0 "$script_exit"
assert_equals "dispatch sequence" "$(cat <<EOF
$(dispatch_line publish.yml changeset-operations@v0.2.2)
sleep 60
$(dispatch_line publish.yml cargo-changeset@v0.1.8)
$(dispatch_line dist.yml cargo-changeset@v0.1.8)
$(dispatch_line docker.yml cargo-changeset@v0.1.8)
EOF
)" "$stub_calls"

current_case="no dist or docker without a cargo-changeset tag"
repo="$work_dir/library-only-release"
create_workspace_repo "$repo"
tag_head "$repo" "changeset-core@v0.0.5" "changeset-parse@v0.0.5" "changeset-version@v0.0.5" "changeset-operations@v0.2.2"
run_script "$repo"
assert_equals "exit code" 0 "$script_exit"
assert_equals "dist not dispatched" 0 "$(count_lines "workflow run dist.yml")"
assert_equals "docker not dispatched" 0 "$(count_lines "workflow run docker.yml")"
assert_equals "publish dispatched for each tag" 4 "$(count_lines "workflow run publish.yml")"

current_case="nothing dispatched when no tags point at HEAD"
repo="$work_dir/no-tags"
create_workspace_repo "$repo"
run_script "$repo"
assert_equals "exit code" 0 "$script_exit"
assert_equals "stub invocations" "" "$stub_calls"
assert_contains "explains no-op" "No tags point at HEAD" "$script_output"

if [ "$failed_assertions" -gt 0 ]; then
  echo "$failed_assertions assertion(s) failed."
  exit 1
fi

echo "All dispatch-publish.sh tests passed."
