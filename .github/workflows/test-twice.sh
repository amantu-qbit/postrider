#!/usr/bin/env bash
# test-twice.sh <arguments for cargo test>: runs the tests, and those that failed once more, each by itself.
#
# Thousands of tests on a busy machine, many of them with real clocks and connections: one of them now and then fails
# for reasons that have nothing to do with the program. One that fails twice is wrong. One that passes the second time
# is named as a warning in the summary of the run, so that somebody looks after it.
set -uo pipefail
log=$(mktemp)
# Colours would hide the words that are looked for below.
export CARGO_TERM_COLOR=never
cargo test "$@" 2>&1 | tee "$log" && exit 0

failed=$(LC_ALL=C sed -nE 's/^test ([^ ]+)( - should panic)? \.\.\. FAILED\r?$/\1/p' "$log" | sort -u)
# Each program that failed has to say which tests did. Otherwise it crashed, or something could not be built.
programs=$(grep -ac '^test result: FAILED' "$log")
broken=$(LC_ALL=C sed -nE 's/^error: ([0-9]+) targets? failed:\r?$/\1/p' "$log")
count=$(grep -c . <<< "$failed")
# Examples in the documentation have names with blanks, and are not tried again.
others=$(grep -aE '^test .* \.\.\. FAILED' "$log" | grep -acvE '^test [^ ]+( - should panic)? \.\.\. FAILED')
if [ "$count" -eq 0 ] || [ "$count" -gt 3 ] || [ "$others" -ne 0 ] || [ "${broken:-0}" -ne "$programs" ]; then
  echo "::error::The tests have failed ($count to try again, $others others, $programs of ${broken:-0} programs)"; exit 1
fi
for name in $failed; do
  echo "--- once more: $name"
  cargo test "$@" -- --exact "$name" 2>&1 | tee "$log" || { echo "::error::$name has failed twice"; exit 1; }
  grep -aqE "^test $name( - should panic)? \.\.\. ok" "$log" || { echo "::error::$name was not run again"; exit 1; }
  echo "::warning::Unsteady: $name failed once and then passed"
done
