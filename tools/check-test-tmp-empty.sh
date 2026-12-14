#!/bin/sh
# Fails, listing what it found, when the temporary directory a test run used
# is not empty.
#
# Usage: tools/check-test-tmp-empty.sh <directory>
#
# Point the test run at a directory of its own, then check it afterwards:
#
#   mkdir -p "$dir"
#   TMPDIR="$dir" cargo test -p dux
#   tools/check-test-tmp-empty.sh "$dir"
#
# Exit status: 0 when the directory exists and is empty, 1 when it holds
# anything (hidden entries included), 2 on a usage error.

set -u

if [ "$#" -ne 1 ] || [ -z "$1" ]; then
    echo "usage: $0 <directory>" >&2
    exit 2
fi

dir=$1
if [ ! -d "$dir" ]; then
    echo "$0: $dir is not a directory" >&2
    exit 2
fi

# -H follows the directory argument itself when it is a symlink.
leftovers=$(find -H "$dir" -mindepth 1 -maxdepth 1 -print 2>&1 | sort)
if [ -n "$leftovers" ]; then
    count=$(printf '%s\n' "$leftovers" | wc -l | tr -d ' ')
    if [ "$count" -eq 1 ]; then noun=entry; else noun=entries; fi
    echo "The test run left $count $noun in $dir:" >&2
    printf '%s\n' "$leftovers" | sed 's/^/  /' >&2
    exit 1
fi
