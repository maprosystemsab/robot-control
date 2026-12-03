#!/usr/bin/env bash
# publicera_robotd_lite.sh — bygger ROBOTENS PROGRAM (robotd) för robotar med SentinAnt Lite
# och lägger det, signerat, i en lokal uppdateringsmapp. När mappen ligger på
# uppdateringsservern hittar robotarna den nya versionen från Inställningar → Robotens
# program i SentinAnt Lite, och ett tryck uppdaterar roboten (README.md, "Robotens program").
#
#   bash scripts/publicera_robotd_lite.sh [--nyheter "Kort text som föraren ser"]
#                                         [--kraver KOMPONENT=VERSION]   t.ex. car_client=31.2 (flera går bra)
#                                         [--ut MAPP] [--nyckel FIL] [--tillat-andrat] [--utan-server]
#
# Mappen (standard paket/uppdatering/) får posten "robotd-lite" med filen
#   robotd-lite-<version>-linux-aarch64      robotd för Pi 4/5, CM5 och MP101 (64 bitar)
# De andra posterna i listan (SentinAnt, SentinAnt Lite, firmware) ligger kvar: skriptet hämtar
# först serverns lista (bara läsning), kontrollerar dess signatur och utgår från den.
#
# Versionen är tiden för senaste commit (0.1.0+ÅÅÅÅMMDDTTMM), så allt ska vara committat.
# robotd korsbyggs HÄR ur git: ett program som byggts på roboten (utan git) har inget
# byggnummer och går inte att jämföra. Koden är öppen, så filen ligger okrypterad.
#
# Car_Client följer INTE med: den byggs på roboten. Kräver den nya robotd en viss Car_Client
# (eller firmware) ska det stå med --kraver, annars får en robot med äldre Car_Client den.
#
# Skriptet rör inte servern och skickar ingenting. Den privata nyckeln ligger i
# ~/Claude/hemligt/sentinant-uppdateringsnyckel-privat.pem (aldrig i git).
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

PAKET="robotd-lite"; MAL="aarch64-unknown-linux-gnu"; PLATTFORM="linux-aarch64"
UT="paket/uppdatering"; NYHETER=""; NYCKEL=(); KRAVER=(); ANDRAT=0; SERVER=(--utga-fran "http://192.168.200.1:8088/sentinant/")
while [ $# -gt 0 ]; do
  case "$1" in
    --ut) UT="$2"; shift 2 ;;
    --nyheter) NYHETER="$2"; shift 2 ;;
    --nyckel) NYCKEL+=(--nyckel "$2"); shift 2 ;;
    --kraver) KRAVER+=(--kraver "$2"); shift 2 ;;
    --tillat-andrat) ANDRAT=1; shift ;;
    --utan-server) SERVER=(); shift ;;   # hämta inte serverns lista först (bara för prov utan nät)
    -h|--hjalp) sed -n '2,25p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "Okänt val: $1" >&2; exit 1 ;;
  esac
done
fel() { echo "FEL: $*" >&2; exit 1; }

# Versionen räknas ur senaste commit: ocommittade ändringar skulle ge ett program som inte
# motsvarar sin version. Prov-miljövariabeln för byggtiden får aldrig följa med.
unset ROBOTD_BYGGE
if [ "$ANDRAT" -eq 0 ] && [ -n "$(git status --porcelain --untracked-files=no)" ]; then
  echo "Det finns ändringar som inte är committade:" >&2
  git status --short --untracked-files=no >&2
  echo "Committa först (eller --tillat-andrat för ett prov)." >&2
  exit 1
fi
# Samma räkning som robotd/build.rs: paketets version + tiden för senaste commit i UTC.
VERSION="$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)+$(TZ=UTC git log -1 --format=%cd --date=format-local:%Y%m%d%H%M)"
NAMN="${VERSION/+/-}"
[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+\+[0-9]{12}$ ]] || fel "versionen $VERSION saknar byggnummer (körs skriptet utanför git?). Robotarna kan inte jämföra en sådan version."
echo "##### robotd (SentinAnt Lite) $VERSION för $PLATTFORM (gren $(git rev-parse --abbrev-ref HEAD), commit $(git rev-parse --short HEAD)) #####"

command -v aarch64-linux-gnu-gcc >/dev/null || fel "korsbygget kräver gcc-aarch64-linux-gnu (sudo apt install gcc-aarch64-linux-gnu) och: rustup target add $MAL"
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc
echo "--- Korsbygger robotd för $PLATTFORM ---"
cargo build --release -p robotd --target "$MAL" 2>&1 | tail -1
BIN="target/$MAL/release/robotd"
[ -f "$BIN" ] || fel "$BIN byggdes inte"
# Programmet går inte att starta här (annan sorts dator): versionen letas upp i filen. Byggskriptet
# räknar bara om den när git-mappen det senast såg ändras; stämmer den inte räknas den om en gång.
if ! grep -a -q -F "$VERSION" "$BIN"; then
  echo "Versionen $VERSION står inte i $BIN: bygger om med omräknad version."
  touch robotd/build.rs
  cargo build --release -p robotd --target "$MAL" 2>&1 | tail -1
fi
grep -a -q -F "$VERSION" "$BIN" || fel "versionen $VERSION står inte i $BIN"
# Ett provbygge (godkänner provnyckeln, som vem som helst kan signera med) publiceras aldrig.
if grep -a -q "ROBOTUPPDATERING-PROVBYGGE-MED-PROVNYCKEL" "$BIN"; then fel "$BIN är ett PROVBYGGE (byggt med provnyckeln) och publiceras inte."; fi
# Rätt sorts fil: ELF, 64 bitar, AArch64 (det roboten själv kontrollerar innan den byter).
[ "$(head -c 4 "$BIN" | od -An -tx1 | tr -d ' ')" = "7f454c46" ] && [ "$(od -An -tu1 -j4 -N1 "$BIN" | tr -d ' ')" = 2 ] && [ "$(od -An -tu2 -j18 -N2 "$BIN" | tr -d ' ')" = 183 ] \
  || fel "$BIN är inget 64-bitars ARM-program"
# Har datorn qemu frågas programmet också (samma provstart som roboten gör).
if command -v qemu-aarch64 >/dev/null 2>&1 && [ -d /usr/aarch64-linux-gnu ]; then
  SVAR="$(qemu-aarch64 -L /usr/aarch64-linux-gnu "$BIN" --version 2>/dev/null || true)"
  [ -z "$SVAR" ] || [ "$SVAR" = "$VERSION" ] || fel "programmet uppger '$SVAR', väntat $VERSION"
fi

mkdir -p "$UT"
FIL="$PAKET-$NAMN-$PLATTFORM"
install -m 755 "$BIN" "$UT/$FIL"
aarch64-linux-gnu-strip "$UT/$FIL"
grep -a -q -F "$VERSION" "$UT/$FIL" || fel "versionen försvann ur filen när den bantades"

echo "--- Lista och signatur ---"
python3 scripts/uppdatering_manifest.py --mapp "$UT" --paket "$PAKET" --version "$VERSION" --nyheter "$NYHETER" \
  --fil "$PLATTFORM=$FIL" "${KRAVER[@]}" "${NYCKEL[@]}" "${SERVER[@]}"

# Sista kontrollen görs av SentinAnt Lite självt, med nyckeln som är inbyggd i programmen
# (samma som robotd har): godkänner det inte mappen gör ingen robot det heller. Hoppas över
# om programmet inte är byggt (det byggs av publicera_lite.sh).
PROGRAM="target/release/robotstyrning"
if [ -x "$PROGRAM" ] && ! grep -a -q "ROBOTUPPDATERING-PROVBYGGE-MED-PROVNYCKEL" "$PROGRAM"; then
  echo "--- Kontroll med den inbyggda nyckeln ---"
  "$PROGRAM" --kontrollera-uppdatering "$UT" || fel "SentinAnt Lite godkänner inte $UT. Lägg INTE ut den."
else
  echo "($PROGRAM finns inte: mappen kontrolleras inte med den inbyggda nyckeln här.)"
fi

echo
echo "Klart: $UT/ innehåller robotd $VERSION för robotar med SentinAnt Lite ($PLATTFORM)."
echo "Ingenting har skickats. Lägg ut mappen på uppdateringsservern (programfilerna först,"
echo "uppdatering.json sist), och på den öppna källan med publicera_oppet.sh (SentinAnt-repot)."
