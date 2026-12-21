#!/usr/bin/env bash
# bygg_linux.sh PAKET — bygger skrivbordsprogrammet för Linux mot glibc 2.35 (Ubuntu 22.04 och
# nyare) med cargo-zigbuild och lägger det i target/release/PAKET, där paket- och
# publiceringsskripten hämtar det.
#
# Varför: byggt rakt på kontorsdatorn (Ubuntu 26.04) krävde programmet glibc 2.43 och startade
# inte på äldre datorer. Uppdateringen föll då vid provstarten, ungefär vid 90 % (2026-12-21,
# gamla datorn). Kräver cargo-zigbuild och zig (~/.local/bin/zig).
set -euo pipefail
PAKET="$1"
MAL="x86_64-unknown-linux-gnu.2.35"
cargo zigbuild --release -p "$PAKET" --target "$MAL" 2>&1 | tail -1
mkdir -p target/release
install -m 755 "target/x86_64-unknown-linux-gnu/release/$PAKET" "target/release/$PAKET"
HOGST="$(objdump -T "target/release/$PAKET" | grep -oP 'GLIBC_[0-9.]+' | sort -Vu | tail -1)"
[ "$HOGST" = "GLIBC_2.35" ] || { echo "FEL: $PAKET kräver $HOGST (ska vara högst GLIBC_2.35)" >&2; exit 1; }
echo "  $PAKET byggt mot glibc 2.35"
