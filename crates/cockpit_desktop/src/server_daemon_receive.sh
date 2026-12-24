set -eu
umask 077
dir=${XDG_CACHE_HOME:-$HOME/.cache}/yetack/sent
mkdir -p "$dir"
find "$dir" -type f -mmin +60 -exec rm -f {} + 2>/dev/null || true
file=$(mktemp "$dir/yetack.XXXXXX")
if ! cat >"$file"; then
    rm -f "$file"
    exit 1
fi
echo "$file"
