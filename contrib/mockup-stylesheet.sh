#!/bin/sh
# Prints an app's style sheet, for a mockup, then what lets the mockup's page scroll:
#   sh contrib/mockup-stylesheet.sh desktop|mobile
set -eu
cd "$(dirname "$0")/.."
case "${1-}" in
  desktop)
    # The files that style.rs lists, in its order.
    grep -o 'style/[a-z-]*\.css' crates/cockpit_desktop/src/style.rs |
      sed 's#^#crates/cockpit_desktop/src/#' | xargs cat
    ;;
  mobile) cat crates/cockpit_mobile/src/style.css ;;
  *)
    echo "usage: sh contrib/mockup-stylesheet.sh desktop|mobile" >&2
    exit 2
    ;;
esac
cat contrib/mockup.css
