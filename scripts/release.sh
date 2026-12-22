#!/usr/bin/env bash
# Publishes the version in Cargo.toml. Run it on a Mac, from main, once the
# version bump is pushed and the Guest workflow is done with it: it builds the
# macOS app here, puts the guest that the workflow built and tested in it,
# signs and notarizes it, puts it in a draft release and pushes the tag. The
# Release workflow then builds the Linux packages on GitHub, adds them and
# publishes the release.
#
# The app is built here because a macOS runner costs ten times a Linux one.
# Usage: scripts/release.sh [--draft]
#   --draft: leaves the release as a draft and pushes no tag.
set -euo pipefail
cd "$(dirname "$0")/.."

fail() {
    echo "release: $*" >&2
    exit 1
}

draft=false
case ${1:-} in
    "") ;;
    --draft) draft=true ;;
    *) fail "unknown option $1" ;;
esac
[[ $(uname -s) == Darwin ]] || fail "run this on a Mac: it builds the macOS app"
version=$(cargo metadata --no-deps --format-version 1 \
    | jq -r '.packages[] | select(.name == "hidecore-ui") | .version')
tag=v$version

[[ -z $(git status --porcelain) ]] || fail "commit or stash your changes first"
[[ $(git branch --show-current) == main ]] || fail "release from main"
git fetch -q origin main
[[ $(git rev-parse HEAD) == $(git rev-parse origin/main) ]] \
    || fail "push main first, so the tag is on a commit GitHub has"
if git ls-remote --exit-code --tags origin "refs/tags/$tag" >/dev/null; then
    fail "$tag exists already: bump the version in Cargo.toml"
fi

# Releases are signed with the Developer ID and notarized: the API key's
# details live in scripts/release.env, kept out of git.
[[ -f scripts/release.env ]] && source scripts/release.env
: "${NOTARY_KEY:?set NOTARY_KEY, NOTARY_KEY_ID and NOTARY_ISSUER in scripts/release.env}"
: "${NOTARY_KEY_ID:?set NOTARY_KEY_ID in scripts/release.env}"
: "${NOTARY_ISSUER:?set NOTARY_ISSUER in scripts/release.env}"
export NOTARY_KEY NOTARY_KEY_ID NOTARY_ISSUER
[[ -f $NOTARY_KEY ]] || fail "no API key at $NOTARY_KEY"
probe=$(mktemp)
cp /usr/bin/true "$probe"
if ! codesign --force --sign "Developer ID Application" "$probe" 2>/dev/null; then
    rm -f "$probe"
    fail "cannot sign: is there a Developer ID Application certificate, and is the login keychain unlocked? (security unlock-keychain)"
fi
rm -f "$probe"

scripts/fetch-guest.sh target/release-guest
for target in aarch64-apple-darwin x86_64-apple-darwin; do
    rustup target add "$target"
    cargo build --release --target "$target" -p hidecore-cli -p hidecore-daemon -p hidecore-ui
done
rm -rf dist
scripts/package-macos.sh "$version" target/release-guest

# Without the version, so that releases/latest/download/<name> always gives
# the newest: the website links there.
cp -c "dist/hideCore-$version-macos-universal.dmg" dist/hideCore-macos.dmg

# A leftover draft from a run that stopped halfway.
gh release delete "$tag" --yes 2>/dev/null || true
kind=()
[[ $version == *-* ]] && kind=(--prerelease)
# The sources go with the programs, in the same place: that is what the GPL asks
# of who hands them on (ADR 0025).
gh release create "$tag" dist/*.dmg "dist/hideCore-$version-sources.tar" --draft ${kind[@]+"${kind[@]}"} \
    --title "hideCore $version" --generate-notes --target "$(git rev-parse HEAD)"
if $draft; then
    echo "$tag is a draft, seen only by you. It has no tag yet."
    exit
fi

git tag "$tag"
git push origin "refs/tags/$tag"
echo
echo "Pushed $tag. The Release workflow adds the Linux packages and publishes the"
echo "release: gh run watch \$(gh run list -w release.yml -L 1 --json databaseId -q '.[0].databaseId')"
echo "The Homebrew cask follows within six hours of that."
