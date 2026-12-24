# Runs on the other computer, given to its `sh` by hideCore's own ssh: says where the engine
# is, the same one that `docker` there would use, and lives until hideCore closes its end.
# `asked` is set before it, to a path or to nothing.
hidecore_find() {
    say() { printf 'hidecore %s\n' "$*"; }
    denied=
    try() {
        [ -S "$1" ] || return 1
        if [ -r "$1" ] && [ -w "$1" ]; then
            say "socket $1"
            return 0
        fi
        [ -n "$denied" ] || denied=$1
        return 1
    }
    # Only a shell in a container needs it.
    command -v docker >/dev/null 2>&1 || say without
    id=$(id -u)
    if [ -n "$asked" ]; then
        try "$asked" && return
    else
        host=${DOCKER_HOST:-}
        if [ -z "$host" ] && command -v docker >/dev/null 2>&1; then
            host=$(docker context inspect --format '{{.Endpoints.docker.Host}}' </dev/null 2>/dev/null)
        fi
        case $host in
        unix://*) try "${host#unix://}" && return ;;
        esac
        for path in /var/run/docker.sock "/run/user/$id/docker.sock" "$HOME/.docker/run/docker.sock" \
            "$HOME/.hidecore/run/docker.sock" "/run/user/$id/podman/podman.sock" /run/podman/podman.sock; do
            try "$path" && return
        done
    fi
    if [ -n "$denied" ]; then say "denied $denied"; else say nothing; fi
}
hidecore_find
exec cat >/dev/null
