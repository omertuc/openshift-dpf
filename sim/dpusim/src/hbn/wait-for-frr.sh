#!/bin/bash
# Run inside the HBN pod. Its stock FRR launcher cannot handle a restart until
# watchfrr finishes its initial startup, which can take ~18s on HBN 3.4.0.
run=/run/frr
start=$SECONDS
printf 'dpusim: waiting for the initial HBN FRR startup before starting NVUE\n'
while (( SECONDS - start < 60 )); do
    if [[ -f "$run/watchfrr.pid" && "$run/watchfrr.started" -nt "$run/watchfrr.pid" ]] &&
       read -r pid 2>/dev/null < "$run/watchfrr.pid" && [[ "$pid" =~ ^[1-9][0-9]*$ ]] &&
       read -r comm 2>/dev/null < "/proc/$pid/comm" && [[ "$comm" == watchfrr ]]; then
        printf 'dpusim: watchfrr (pid %s) finished startup after %ss; starting NVUE\n' "$pid" "$((SECONDS - start))"
        exec /usr/bin/python3 /usr/sbin/nvued --daemon
    fi
    sleep 0.2
done
printf 'dpusim: timed out waiting for a live watchfrr and its current startup marker; NVUE not started\n' >&2
exit 1
