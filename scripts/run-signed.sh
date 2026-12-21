#!/bin/sh
# Cargo's runner on macOS: signs the binary ad hoc with the virtualization
# entitlement, which Virtualization.framework requires, then runs it.
# Ad hoc signing needs no keychain, so it works from any shell.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
codesign --force --sign - --entitlements "$here/hidecore.entitlements" "$1" 2>/dev/null
exec "$@"
