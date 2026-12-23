#!/usr/bin/env bash
# test-settings-ppsspp.sh -- Drive the PSP Settings (theme picker) flow with an
# AUTORUN.txt in PPSSPPHeadless and save a screenshot of each step.
#
# Needs Docker, and cargo-psp unless AUTORUN_EBOOT is set (lib-ppsspp.sh).
# Output: screenshots/settings-test/*.png. Exits non-zero if the script does not
# finish.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=scripts/lib-ppsspp.sh
source "$SCRIPT_DIR/lib-ppsspp.sh"

ppsspp_autorun "$SCRIPT_DIR/../screenshots/settings-test" 40 <<'EOF'
# Open Settings -> pick Retro CGA -> apply -> screenshot at each step.
# Frame budget: 60 frames are one second.

log boot ok, capturing dashboard
wait 60
screenshot ms0:/PSP/GAME/OASISOS/01-dashboard-initial.png

log opening Settings via launch
launch settings
wait 90
screenshot ms0:/PSP/GAME/OASISOS/02-settings-opened.png

log navigate down to Retro CGA (preset index 3)
press down
wait 6
press down
wait 6
press down
wait 30
screenshot ms0:/PSP/GAME/OASISOS/03-retrocga-highlighted.png

log apply theme
press cross
wait 60
screenshot ms0:/PSP/GAME/OASISOS/04-theme-applied.png

log close Settings via Cancel
press circle
wait 60
screenshot ms0:/PSP/GAME/OASISOS/05-dashboard-with-new-theme.png

log all done
exit 0
EOF
