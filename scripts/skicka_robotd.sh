#!/usr/bin/env bash
# skicka_robotd.sh — körs på DATORN. Kopierar projektet till Pi:n och kör
# scripts/uppdatera_robotd.sh där (bygg, installera, starta om robotd.service).
#
#   bash scripts/skicka_robotd.sh                       RobAnt, bara uppdatera
#   bash scripts/skicka_robotd.sh --aktivera            RobAnt, och slå på autostart
#   bash scripts/skicka_robotd.sh --stang-av            RobAnt, stäng av tjänsten
#   PI=robant@192.168.200.10 bash scripts/skicka_robotd.sh ...   annan robot
#
# Frågar efter Pi:ns sudo-lösenord (en gång).

set -euo pipefail

PI="${PI:-robant@192.168.200.10}"
cd "$(dirname "${BASH_SOURCE[0]}")/.."

echo "--- Kopierar till ${PI}:robot-control ---"
rsync -a --exclude target --exclude .git --exclude osm_tiles --include '/rise_sdvp/Linux/Car_Client/res/**' --exclude '*.png' ./ "${PI}:robot-control/"

# Koden skickas utan .git, så bygget på roboten vet inte sin version: den räknas här (tiden för
# senaste commit, som i robotd/build.rs) och skickas med. Utan den uppger robotd bara "0.1.0",
# och uppdateringen av robotens program från SentinAnt Lite kan inte jämföra versioner.
BYGGE="$(TZ=UTC git log -1 --format=%cd --date=format-local:%Y%m%d%H%M 2>/dev/null || true)"
[[ "$BYGGE" =~ ^[0-9]{12}$ ]] || BYGGE=""
ssh -t "$PI" "cd robot-control && ROBOTD_BYGGE=$BYGGE bash scripts/uppdatera_robotd.sh ${1:-}"
