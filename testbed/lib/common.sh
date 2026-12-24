# Shared by up, down, status and reset. Sourced, not run.
# shellcheck shell=bash

set -euo pipefail

TESTBED="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
RUN="${POSTRIDER_TESTBED_RUN:-$TESTBED/run}"
# First thousand of the port range. Everything lives in 20000-23999 by default: above the well-known
# ports, below the range Linux picks source ports from (32768 and up).
PORTS="${POSTRIDER_TESTBED_PORTS:-20}"
HOST=127.0.0.1
PASSWORD="testbed-pass"
STALWART_VERSION=1.3.2

FULL=$((PORTS * 1000))
MINIMAL=$((FULL + 1000))
STALWART=$((FULL + 2000))
EXTRA=$((FULL + 3000))

say() { printf '%s\n' "$*"; }
warn() { printf 'testbed: %s\n' "$*" >&2; }
die() { warn "$*"; exit 1; }

# Only one script at a time changes the testbed. The lock is held by file descriptor 9 of this
# shell, so it goes away with the process however that ends. Everything started in the background
# has to close it (`9>&-`), or the lock would outlive the script.
lock() {
    mkdir -p "$RUN"
    exec 9>"$RUN/.lock"
    if ! flock -n 9; then
        warn "waiting for another testbed command to finish"
        flock -w 120 9 || die "another testbed command has held $RUN/.lock for two minutes"
    fi
}

# Signs in without TLS. An open port says little: Dovecot listens even if it cannot check passwords.
# signs_in PORT USER
signs_in() (
    exec 8<>"/dev/tcp/$HOST/$1" || exit 1
    printf 'a LOGIN %s %s\r\nb LOGOUT\r\n' "$2" "$PASSWORD" >&8
    while IFS= read -r -t 10 line <&8; do
        case "$line" in
        "a OK"*) exit 0 ;;
        "a "*) exit 1 ;;
        esac
    done
    exit 1
) 2>/dev/null

# Whether Postfix greets and offers to check passwords, which it does only if it reaches Dovecot.
takes_mail() (
    exec 8<>"/dev/tcp/$HOST/$1" || exit 1
    printf 'EHLO testbed.test\r\nQUIT\r\n' >&8
    while IFS= read -r -t 10 line <&8; do
        [[ "$line" != 250?AUTH* ]] || exit 0
    done
    exit 1
) 2>/dev/null

port_open() { (exec 3<>"/dev/tcp/$HOST/$1") 2>/dev/null; }

# wait_for SECONDS COMMAND...
wait_for() {
    local deadline=$((SECONDS + $1))
    shift
    until "$@"; do
        ((SECONDS < deadline)) || return 1
        sleep 0.05
    done
}

# Runs a server without the caller's environment: proxies, certificate paths and locale settings of
# whoever typed `up` must not decide how tests go.
# An array and not a function, so that `$!` is the server itself and not a shell around it.
CLEAN_ENV=(env -i "PATH=$PATH" LC_ALL=C TZ=UTC "SSL_CERT_FILE=$RUN/tls/ca.pem")

# Whether the process in a pid file is alive and still the program we started. A pid file that
# survived a reboot or a container restart can name somebody else's process.
# running PIDFILE WORD-IN-COMMAND-LINE
running() {
    local pid
    [[ -r "$1" ]] || return 1
    pid="$(tr -dc 0-9 <"$1")"
    [[ -n "$pid" && -r "/proc/$pid/cmdline" ]] || return 1
    tr '\0' ' ' <"/proc/$pid/cmdline" | grep -qF -- "$2"
}

# stop_pid PIDFILE WORD-IN-COMMAND-LINE [PORT]   with a port, waits until that is free, too
stop_pid() {
    local pid
    if running "$1" "$2"; then
        pid="$(tr -dc 0-9 <"$1")"
        kill "$pid" 2>/dev/null || true
        if ! wait_for 10 pid_gone "$pid"; then
            kill -9 "$pid" 2>/dev/null || true
        fi
        [[ -z "${3:-}" ]] || wait_for 10 port_closed "$3" || warn "port $3 is still in use"
    fi
    rm -f "$1"
}
pid_gone() { [[ ! -d "/proc/$1" ]] || grep -q '^State:[[:space:]]*Z' "/proc/$1/status" 2>/dev/null; }

# answers PORT SERVER   waits for the port, but not for a server that has already died
answers() {
    local deadline=$((SECONDS + 30))
    until port_open "$1"; do
        # Asked twice, because between fork and exec a new server still looks like this shell.
        "${2}_up" || { sleep 0.3 && "${2}_up"; } || return 1
        ((SECONDS < deadline)) || return 1
        sleep 0.05
    done
}

full_up() { running "$RUN/full/base/master.pid" dovecot; }
minimal_up() { running "$RUN/minimal/base/master.pid" dovecot; }
postfix_up() { running "$RUN/postfix/queue/pid/master.pid" master; }
helper_up() { running "$RUN/helper/pid" helper.py; }
stalwart_up() { running "$RUN/stalwart/pid" stalwart; }

port_closed() { ! port_open "$1"; }

# Both Dovecot and Postfix pass the signal on to their children. Those hold the ports open a moment
# longer than the parent lives, and a restart has to wait for that. `postfix stop` does the same,
# but looks only once per second.
stop_full() { stop_pid "$RUN/full/base/master.pid" dovecot $((FULL + 993)); }
stop_minimal() { stop_pid "$RUN/minimal/base/master.pid" dovecot $((MINIMAL + 993)); }
stop_postfix() { stop_pid "$RUN/postfix/queue/pid/master.pid" master $((FULL + 25)); }
stop_stalwart() { stop_pid "$RUN/stalwart/pid" stalwart; }
stop_helper() { stop_pid "$RUN/helper/pid" helper.py; }

SERVERS=(helper full minimal stalwart postfix)

# Postfix first and the helper last, so that nobody loses the server they depend on. The others need
# a second each, whatever they do in it.
stop_all() {
    stop_postfix
    stop_full &
    stop_minimal &
    stop_stalwart &
    wait
    stop_helper
}
