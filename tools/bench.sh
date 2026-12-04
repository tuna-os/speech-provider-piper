#!/bin/bash
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Latency benchmark of a Piper provider binary through libspiel, on a private
# session bus. Builds tools/spiel-bench if needed.
#
#   tools/bench.sh PROVIDER_BINARY VOICE_ID [VOICES_DIR] [RUNS]
#
# Reports, per run: time to the first audible sample after speak() for a
# short, a medium and a long text; and for the long text cancelled 400 ms
# and 50 ms after its first audio: libspiel's cancel latency, how long the
# provider keeps using CPU, and the first audio of a short text spoken right
# after the cancel (a screen reader's key echo). The sink is clock-synced for
# the cancel runs, unsynced otherwise.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
bin=$(realpath "$1") voice=$2 vdir=${3:+$(realpath "$3")} runs=${4:-5}
. "$here/bench-texts.sh"
bench=$here/spiel-bench
if [ ! -x "$bench" ] || [ "$here/spiel-bench.c" -nt "$bench" ]; then
  cc -O2 -Wall -include unistd.h -o "$bench" "$here/spiel-bench.c" \
    $(pkg-config --cflags --libs spiel-1.0 gstreamer-1.0)
fi
if [ -z "${BENCH_IN_BUS:-}" ]; then
  svc=$(mktemp -d)
  trap 'rm -rf "$svc"' EXIT
  mkdir -p "$svc/dbus-1/services"
  cat > "$svc/dbus-1/services/ai.piper.Speech.Provider.service" <<EOS
[D-BUS Service]
Name=ai.piper.Speech.Provider
Exec=/usr/bin/env PIPER_VOICES_PATH=$vdir $bin
EOS
  BENCH_IN_BUS=1 XDG_DATA_DIRS=$svc dbus-run-session -- "$0" "$@"
  exit $?
fi
p=ai.piper.Speech.Provider
echo "## cold start + short"; "$bench" $p "$voice" first "$SHORT" 1
echo "## short";  "$bench" $p "$voice" first "$SHORT" "$runs"
echo "## medium"; "$bench" $p "$voice" first "$MEDIUM" "$runs"
echo "## long";   "$bench" $p "$voice" first "$LONG" "$runs"
echo "## cancel 400 ms after first audio"; CANCEL_AFTER_MS=400 "$bench" $p "$voice" cancel "$LONG" "$SHORT" "$runs"
echo "## cancel 50 ms after first audio";  CANCEL_AFTER_MS=50 "$bench" $p "$voice" cancel "$LONG" "$SHORT" "$runs"
pid=$(gdbus call --session -d org.freedesktop.DBus -o /org/freedesktop/DBus \
  -m org.freedesktop.DBus.GetConnectionUnixProcessID $p | sed -n 's/^(uint32 \([0-9]*\),)$/\1/p')
[ -n "$pid" ] && kill "$pid"
