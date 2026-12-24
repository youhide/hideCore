# Runs on the far side, given to `sh` by the app's own ssh: says where the engine is, the
# same one that `docker` there would use, then lives until the app closes its end.
say() { printf 'hidecore %s\n' "$*"; }
none=
try() {
    [ -S "$1" ] || return 1
    if [ -r "$1" ] && [ -w "$1" ]; then
        say socket "$1"
        return 0
    fi
    none="denied $1"
    return 1
}
id=$(id -u)
docker=$(command -v docker 2>/dev/null) || docker=
host=${DOCKER_HOST:-}
[ -n "$host" ] || [ -z "$docker" ] || host=$(docker context inspect --format '{{.Endpoints.docker.Host}}' 2>/dev/null)
say docker "${docker:-none}"
case $host in
unix://*) try "${host#unix://}" ;;
*) false ;;
esac || try /var/run/docker.sock || try "/run/user/$id/docker.sock" || try "$HOME/.docker/run/docker.sock" ||
    try "$HOME/.hidecore/run/docker.sock" || try "/run/user/$id/podman/podman.sock" || try /run/podman/podman.sock ||
    say "${none:-nothing}"
exec cat >/dev/null
