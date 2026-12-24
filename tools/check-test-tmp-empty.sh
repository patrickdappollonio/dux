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
# A leftover is listed with every path inside it, in full, so a failure points
# at the fixture and the test that made it. A `.git` folder is summarised as one
# line, followed by the paths inside it when it holds at most FEW_GIT_ENTRIES,
# which name the git command that wrote them. A leftover that is a file is named
# with its size.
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

FEW_GIT_ENTRIES=5

# Lists every path inside folder $1, sorted. A `.git` folder is listed as one
# line with its path and how many entries it holds, then, when they are few, the
# path of each entry. Links are listed as themselves and never followed.
list_inside() {
    find "$1" -mindepth 1 \( -name .git -type d -prune -print \) -o -print | sort |
        while IFS= read -r path; do
            if [ "${path##*/}" = .git ] && [ -d "$path" ] && [ ! -L "$path" ]; then
                entries=$(find "$path" -mindepth 1 | wc -l | tr -d ' ')
                if [ "$entries" -eq 1 ]; then noun=entry; else noun=entries; fi
                echo "$path (a git folder holding $entries $noun)"
                if [ "$entries" -le "$FEW_GIT_ENTRIES" ]; then
                    find "$path" -mindepth 1 | sort | sed "s/^/  /"
                fi
            else
                echo "$path"
            fi
        done
}

# -H follows the directory argument itself when it is a symlink.
leftovers=$(find -H "$dir" -mindepth 1 -maxdepth 1 -print 2>&1 | sort)
if [ -n "$leftovers" ]; then
    count=$(printf '%s\n' "$leftovers" | wc -l | tr -d ' ')
    if [ "$count" -eq 1 ]; then noun=entry; else noun=entries; fi
    echo "The test run left $count $noun in $dir:" >&2
    printf '%s\n' "$leftovers" | sed 's/^/  /' >&2
    printf '%s\n' "$leftovers" | while IFS= read -r leftover; do
        # A link is described as itself and never followed.
        if [ -L "$leftover" ]; then
            echo "Leftover $leftover is a symbolic link." >&2
            continue
        fi
        if [ -f "$leftover" ]; then
            echo "Leftover $leftover is a file of $(wc -c < "$leftover" | tr -d ' ') bytes." >&2
            continue
        fi
        if [ ! -d "$leftover" ]; then
            echo "Leftover $leftover is neither a file nor a folder." >&2
            continue
        fi
        echo "Inside $leftover:" >&2
        listing=$(list_inside "$leftover")
        if [ -z "$listing" ]; then
            echo "  (empty)" >&2
            continue
        fi
        printf '%s\n' "$listing" | sed 's/^/  /' >&2
    done
    exit 1
fi
