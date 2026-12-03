set -eu
if [ ! -f "$1/file" ]; then
    mkdir -p "$1"
    printf 'sibling\n' > "$1/victim"
    if [ "$3" = symlink ]; then
        ln -s victim "$1/file.unshare"
    else
        cp "$1/victim" "$1/file.unshare"
    fi
fi
cat "$2" >> "$1/file"
