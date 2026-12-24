#!/usr/bin/env bash
# Puts the guest images of this commit in DEST/x86_64 and DEST/aarch64, as
# the Guest workflow built them and booted them: a release carries what was
# tested, for the processor of this Mac and for the other. DEST/sources gets
# the sources that go with the release.
# Usage: scripts/fetch-guest.sh DEST [windows]
#   windows       only what scripts/package-windows.ps1 takes: DEST/x86_64 has what Windows
#                 gives WSL, and the sources in it
#   GUEST_BRANCH  the branch it was built for, main unless given
set -euo pipefail
cd "$(dirname "$0")/.."

dest=$1
for_windows=""
case ${2:-} in
    "") ;;
    windows) for_windows=yes ;;
    *) echo "for what: ${2}?" >&2; exit 2 ;;
esac
# What the guest is made from, as the workflow has it.
paths=()
while IFS= read -r path; do
    paths+=(":(glob)$path")
done < <(sed -n '/^    paths:/,/^  [a-z]/s/^      - "\(.*\)"$/\1/p' .github/workflows/guest.yml)
[[ ${#paths[@]} -gt 0 ]] || { echo "no paths in guest.yml" >&2; exit 1; }

run=""
while read -r id commit; do
    # The newest that has the same sources, whatever else changed since.
    if git cat-file -e "$commit" 2>/dev/null && git diff --quiet "$commit" HEAD -- "${paths[@]}"; then
        run=$id
        break
    fi
# GitHub's own filter for successful runs can leave out the newest.
done < <(gh run list -w guest.yml --branch "${GUEST_BRANCH:-main}" -L 40 --json databaseId,headSha,conclusion \
    -q '.[] | select(.conclusion == "success") | "\(.databaseId) \(.headSha)"')
if [[ -z $run ]]; then
    echo "the Guest workflow has no finished run for these sources: wait for it, or start it with" >&2
    echo "  gh workflow run guest.yml" >&2
    exit 1
fi

echo "The guest of run $run ($commit)"
# It is 1.5 GB, most of it sources.
if [[ $(cat "$dest/run" 2>/dev/null) == "$run${for_windows:+ windows}" ]]; then
    echo "It is in $dest already."
    exit
fi
rm -f "$dest/run"
# Beside what it becomes, gh's archives too: the Mac's own disk may have no room.
mkdir -p "$dest"
work=$(mktemp -d "$(cd "$dest" && pwd)/.work.XXXXXX")
trap 'rm -rf "$work"' EXIT
export TMPDIR=$work
# One by one: a connection that breaks costs only the one it was at.
names=(guest-x86_64 guest-arm64 sources-x86_64 sources-arm64)
[[ -z $for_windows ]] || names=(wsl-x86_64 guest-x86_64 sources-x86_64)
for name in "${names[@]}"; do
    for try in 1 2 3 4 5; do
        rm -rf "${work:?}/$name"
        gh run download "$run" --name "$name" --dir "$work/$name" && continue 2
        echo "$name did not come whole (try $try)" >&2
        sleep $((try * 5))
    done
    exit 1
done
if [[ -n $for_windows ]]; then
    to=$dest/x86_64
    # The list of licenses is of the base system, which is the same in both.
    mv "$work/guest-x86_64/licenses.json" "$work/wsl-x86_64/"
    mv "$work/sources-x86_64" "$work/wsl-x86_64/sources"
    for part in distribution.tar.gz base.tar.gz pasta licenses.json; do
        [[ -s $work/wsl-x86_64/$part ]] || { echo "run $run has no $part for Windows" >&2; exit 1; }
    done
    rm -rf "$to"
    mv "$work/wsl-x86_64" "$to"
    echo "$run windows" > "$dest/run"
    exit
fi
rm -rf "$dest/sources"
mkdir -p "$dest/sources"
for pair in x86_64:x86_64 arm64:aarch64; do
    from=$work/guest-${pair%:*}
    to=$dest/${pair#*:}
    [[ -s $from/kernel && -s $from/base.img && -s $from/licenses.json ]] || { echo "run $run has no whole $from" >&2; exit 1; }
    rm -rf "$to"
    mkdir -p "$to"
    mv "$from"/* "$to/"
    # The same for both, but for what only one of them has.
    cp -R "$work/sources-${pair%:*}/." "$dest/sources/"
done
echo "$run" > "$dest/run"
