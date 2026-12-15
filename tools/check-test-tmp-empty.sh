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
# A leftover is listed with what is inside it, a few levels deep, each folder
# capped in entries and the listing capped in lines, so a failure points at the
# fixture and the test that made it. A leftover that is a file is named with
# its size.
#
# Exit status: 0 when the directory exists and is empty, 1 when it holds
# anything (hidden entries included), 2 on a usage error.

set -u

# How deep into a leftover to list, how many lines of each to print, and how
# many leftovers to open at all. A folder shows at most max_dirs of its
# subfolders, the deepest first, and max_files of its other entries, so many
# files or shallow folders in one place cannot push the entries that name the
# test off the end of the listing.
max_depth=5
max_lines=40
max_entries=10
max_dirs=12
max_files=5

if [ "$#" -ne 1 ] || [ -z "$1" ]; then
    echo "usage: $0 <directory>" >&2
    exit 2
fi

dir=$1
if [ ! -d "$dir" ]; then
    echo "$0: $dir is not a directory" >&2
    exit 2
fi

# Lists what is inside folder $1, up to max_depth levels down, sorted by path.
# Each folder keeps max_dirs subfolders and its first max_files other entries
# and says how many more it holds. The subfolders kept are the ones with the
# deepest contents first, the first by path among equals, so a path that sits
# behind many shallow siblings is still listed; what is under a subfolder that
# is not kept is not listed. Links are listed as themselves and never followed.
list_inside() {
    {
        find "$1" -mindepth 1 -maxdepth "$max_depth" -type d -print | sort | sed 's/^/d /'
        find "$1" -mindepth 1 -maxdepth "$max_depth" ! -type d -print | sort | sed 's/^/f /'
    } | awk -v root="$1" -v max_dirs="$max_dirs" -v max_files="$max_files" '
        # The number of slashes in a path: how deep it sits.
        function depth_of(path,    copy) {
            copy = path
            return gsub(/\//, "", copy)
        }
        # The folder that holds a path.
        function parent_of(path,    up) {
            up = path
            sub(/\/[^\/]*$/, "", up)
            return up
        }
        {
            count++
            kind[count] = substr($0, 1, 1)
            path[count] = substr($0, 3)
            parent[count] = parent_of(path[count])
            depth = depth_of(path[count])
            # Every folder above this path, itself included, reaches this deep.
            up = path[count]
            while (length(up) > length(root)) {
                if (!(up in reach) || depth > reach[up]) {
                    reach[up] = depth
                }
                next_up = parent_of(up)
                if (next_up == up) {
                    break
                }
                up = next_up
            }
            if (kind[count] == "d") {
                index_of[path[count]] = count
                subdirs[parent[count]]++
                subdir[parent[count], subdirs[parent[count]]] = count
            }
        }
        END {
            # Each folder keeps the max_dirs subfolders that reach deepest.
            for (folder in subdirs) {
                for (slot = 1; slot <= max_dirs; slot++) {
                    best = 0
                    for (n = 1; n <= subdirs[folder]; n++) {
                        candidate = subdir[folder, n]
                        if (candidate in kept) {
                            continue
                        }
                        if (best == 0 || reach[path[candidate]] > reach[path[best]]) {
                            best = candidate
                        }
                    }
                    if (best == 0) {
                        break
                    }
                    kept[best] = 1
                }
            }
            # A parent comes before its children in each kind, so whether a
            # folder is listed is known by the time its entries are reached.
            for (i = 1; i <= count; i++) {
                folder = parent[i]
                if (folder in index_of && !(index_of[folder] in listed)) {
                    continue
                }
                if (kind[i] == "d") {
                    if (!(i in kept)) {
                        more[folder]++
                        continue
                    }
                    listed[i] = 1
                } else if (++files[folder] > max_files) {
                    more[folder]++
                    continue
                }
                print path[i]
            }
            for (folder in more) {
                print folder "/ ... and " more[folder] " more entries not shown"
            }
        }' | sort
}

# -H follows the directory argument itself when it is a symlink.
leftovers=$(find -H "$dir" -mindepth 1 -maxdepth 1 -print 2>&1 | sort)
if [ -n "$leftovers" ]; then
    count=$(printf '%s\n' "$leftovers" | wc -l | tr -d ' ')
    if [ "$count" -eq 1 ]; then noun=entry; else noun=entries; fi
    echo "The test run left $count $noun in $dir:" >&2
    printf '%s\n' "$leftovers" | sed 's/^/  /' >&2
    printf '%s\n' "$leftovers" | head -n "$max_entries" | while IFS= read -r leftover; do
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
        printf '%s\n' "$listing" | head -n "$max_lines" | sed 's/^/  /' >&2
        total=$(printf '%s\n' "$listing" | wc -l | tr -d ' ')
        if [ "$total" -gt "$max_lines" ]; then
            echo "  ... and $((total - max_lines)) more lines not shown" >&2
        fi
    done
    if [ "$count" -gt "$max_entries" ]; then
        echo "Only the first $max_entries entries are opened above." >&2
    fi
    exit 1
fi
