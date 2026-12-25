# Runs on the other computer, given to its `sh` by hideCore's own ssh where that cannot
# forward a socket: carries one connection to the engine after the other, each for as long
# as it lasts. `socket` is set before it, to the engine's.
hidecore_carry() {
    if ! command -v docker >/dev/null 2>&1; then
        printf 'hidecore without\n'
        return
    fi
    # `sh` may have read ahead until here, so nothing more is said to it before this.
    printf 'hidecore ready\n'
    # The word that ends a connection comes with it. What is left of the one before is not it.
    while IFS= read -r word; do
        case $word in
        "hidecore next "*)
            docker --host "unix://$socket" system dial-stdio
            # A first byte that no text has, so that nobody waits to see whether it is one.
            printf '\377%s' "${word#hidecore next }"
            ;;
        esac
    done
}
hidecore_carry
