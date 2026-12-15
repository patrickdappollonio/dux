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
# A leftover is listed with what is inside it, a few levels deep and capped in
# lines, so a failure points at the fixture and the test that made it.
#
# Exit status: 0 when the directory exists and is empty, 1 when it holds
# anything (hidden entries included), 2 on a usage error.

set -u

# How deep into a leftover to list, how many lines of each to print, and how
# many leftovers to open at all.
max_depth=4
max_lines=40
max_entries=10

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
    printf '%s\n' "$leftovers" | head -n "$max_entries" | while IFS= read -r leftover; do
        echo "Inside $leftover:" >&2
        # Without -L a link is listed as itself and never followed.
        listing=$(find "$leftover" -mindepth 1 -maxdepth "$max_depth" -print 2>&1 | sort)
        if [ -z "$listing" ]; then
            echo "  (empty, or not a directory)" >&2
            continue
        fi
        printf '%s\n' "$listing" | head -n "$max_lines" | sed 's/^/  /' >&2
        total=$(printf '%s\n' "$listing" | wc -l | tr -d ' ')
        if [ "$total" -gt "$max_lines" ]; then
            echo "  ... and $((total - max_lines)) more entries not shown" >&2
        fi
    done
    if [ "$count" -gt "$max_entries" ]; then
        echo "Only the first $max_entries entries are opened above." >&2
    fi
    exit 1
fi
