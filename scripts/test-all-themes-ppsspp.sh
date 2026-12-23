#!/usr/bin/env bash
# test-all-themes-ppsspp.sh -- Cycle through every PSP skin preset with an
# AUTORUN.txt in PPSSPPHeadless and save a screenshot of the dashboard for each.
#
# Needs Docker, and cargo-psp unless AUTORUN_EBOOT is set (lib-ppsspp.sh).
# Output: screenshots/all-themes/<skin>.png. Exits non-zero if the script does
# not finish.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=scripts/lib-ppsspp.sh
source "$SCRIPT_DIR/lib-ppsspp.sh"

THEMES=(psix classic balatro retro-cga solarized highcontrast altimit)

{
    echo "wait 60"
    for theme in "${THEMES[@]}"; do
        echo "skin $theme"
        echo "wait 30"
        echo "screenshot ms0:/PSP/GAME/OASISOS/$theme.png"
    done
    echo "exit 0"
} | ppsspp_autorun "$SCRIPT_DIR/../screenshots/all-themes" 60
