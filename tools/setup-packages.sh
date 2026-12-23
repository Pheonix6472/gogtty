#!/bin/sh
# Prepares GitHub for the package sources. Needed once, before the first
# release. Uses gh with your account and can be repeated.
set -eu

fail() { printf 'Error: %s\n' "$*" >&2; exit 1; }
command -v gh >/dev/null || fail "gh is missing"
command -v gpg >/dev/null || fail "gpg is missing"
cd "$(dirname "$0")/.."
repo=$(gh repo view --json nameWithOwner --jq .nameWithOwner)
name="gogtty packages"

# The key stays in your keyring as well. If it gets lost, every user has to
# trust a new one.
if gpg --list-secret-keys "=$name" >/dev/null 2>&1; then
    echo "Using the key \"$name\" from your keyring"
else
    gpg --batch --quiet --passphrase '' --quick-generate-key "$name" ed25519 sign never
    echo "Created the key \"$name\" in your keyring"
fi
gpg --batch --armor --export-secret-keys "=$name" | gh secret set SIGNING_KEY --repo "$repo"

# GitHub Pages takes the files from the workflow, for tags of versions.
gh api "repos/$repo/pages" >/dev/null 2>&1 ||
    gh api --silent --method POST "repos/$repo/pages" -f build_type=workflow
printf '{"deployment_branch_policy":{"protected_branches":false,"custom_branch_policies":true}}' |
    gh api --silent --method PUT "repos/$repo/environments/github-pages" --input -
policies=repos/$repo/environments/github-pages/deployment-branch-policies
gh api "$policies" --jq '.branch_policies[] | select(.type == "tag") | .name' | grep -qx 'v\*' ||
    gh api --silent --method POST "$policies" -f name='v*' -f type=tag
echo "Ready. Publish a version with: ./tools/release.sh 1.2.3"
