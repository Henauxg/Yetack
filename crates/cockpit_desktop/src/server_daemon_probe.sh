PATH=$PATH:$HOME/.local/share/yetack/bin:$HOME/.local/bin:$HOME/.cargo/bin:$HOME/.nix-profile/bin:/nix/var/nix/profiles/default/bin:/run/current-system/sw/bin:/etc/profiles/per-user/$(id -un)/bin
echo "system=$(uname -sm)"
binary=$1
case $binary in
    /*) ;;
    *) binary=$(command -v "$binary" 2>/dev/null) ;;
esac
path=
[ -z "$binary" ] || path=$(readlink -f "$binary" 2>/dev/null)
if [ -z "$path" ] || [ ! -f "$path" ]; then
    echo owner=missing
    exit 0
fi
echo "path=$path"
echo "command=$binary"
folder=${path%/*}
package=
format=
case $path in
    /nix/store/*) owner=nix ;;
    *)
        if command -v dpkg >/dev/null 2>&1; then
            package=$(dpkg -S "$path" 2>/dev/null | head -n 1 | cut -d : -f 1)
            format=deb
        fi
        if [ -z "$package" ] && command -v rpm >/dev/null 2>&1; then
            package=$(rpm -qf --queryformat "%{NAME}" "$path" 2>/dev/null) || package=
            format=rpm
        fi
        if [ -n "$package" ]; then
            owner="package $format $package"
        elif [ -w "$folder" ] && {
            [ "$folder" = "$(readlink -f "$HOME/.local/share/yetack/bin")" ] ||
                [ "$folder" = "$(readlink -f "$HOME/.local/bin")" ]
        }; then
            owner=app
        else
            owner=other
        fi
        ;;
esac
echo "owner=$owner"
echo "version=$("$path" --version 2>/dev/null | head -n 1)"
