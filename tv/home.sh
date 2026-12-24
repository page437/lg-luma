#!/bin/sh
# Optional native Home replacement. The webosbrew hook has no .sh suffix.
STATE=/var/lib/luma-home
# The cold-boot hook is a symlink to the copied $STATE/home.sh: find luma-helper beside its target.
SCRIPT=$0
if [ -L "$SCRIPT" ]; then
  LINK=$(readlink "$SCRIPT") || exit 1
  case "$LINK" in /*) SCRIPT=$LINK ;; *) SCRIPT=$(dirname -- "$SCRIPT")/$LINK ;; esac
fi
SCRIPT_DIR=$(CDPATH='' cd -- "$(dirname -- "$SCRIPT")" && pwd) || exit 1
COMMAND=${1:-boot}
case "$COMMAND" in
  enable|disable|restore|status|apply|boot|early|pin|unpin|startup-home) ;;
  *) printf '%s\n' 'Usage: home.sh enable [APP_DIR] [HOME_ID] | disable | restore | status | startup-home on|off' >&2; exit 1 ;;
esac
[ "$(id -u)" = 0 ] || { printf '%s\n' 'Run as root.' >&2; exit 1; }
# boot only schedules the copied $STATE/home.sh apply, which checks for the helper itself; the
# early and pin fast paths are shell only.
case "$COMMAND" in
  boot|early|pin) ;;
  *) [ -x "$SCRIPT_DIR/luma-helper" ] ||
    { printf '%s\n' 'The native Luma TV helper is missing.' >&2; exit 1; } ;;
esac
if [ "$COMMAND" = enable ] && grep -q 'release [569]\.' /etc/starfish-release 2>/dev/null; then
  printf '%s\n' \
    'Enabling Luma Home (webOS 5/6/24) will:' \
    '  1. Close any running normal Luma instance.' \
    "  2. Create $STATE with integration scripts and saved state." \
    "  3. Bind-mount Luma's executable over the selected LG Home executable." \
    "     LG's Home manifest and role stay; Luma registers with SAM itself." \
    '  4. Stop the previous Home process and launch Luma as Home.' \
    '  5. Install /var/lib/webosbrew/init.d/64-luma-home to reapply the mount at cold boot.' \
    '  6. Register the LS2 service com.webos.service.lumahome (luma-early) and a compositor key' \
    '     filter, so a cold boot opens Luma at about 20 s instead of after the Homebrew hooks.' \
    '  Power-on and Back/Exit keep the TV input policy unless startup-home is explicitly enabled.' \
    '' \
    "LG Home's original executable remains underneath the mount." \
    'Home Auto Launch and Quick Start+ retain their current settings.' \
    "Restore LG Home with: sh $STATE/home.sh disable" \
    ''
elif [ "$COMMAND" = enable ]; then
  printf '%s\n' \
    'Enabling Luma Home will:' \
    '  1. Close any running normal Luma instance.' \
    "  2. Create $STATE with integration scripts, saved state and a staged native Home app linked to Luma." \
    "  3. Bind-mount $STATE/app over /usr/palm/applications/com.webos.app.home." \
    '  4. Temporarily block and release Home so SAM rereads its manifest.' \
    '  5. Stop the previous Home process and launch Luma as Home.' \
    '  6. Install /var/lib/webosbrew/init.d/64-luma-home to reapply the mount at cold boot.' \
    '' \
    "LG Home's original files remain underneath the mount." \
    'Home Auto Launch and Quick Start+ retain their current settings.' \
    "Restore LG Home with: sh $STATE/home.sh disable" \
    ''
fi
if [ "$COMMAND" = enable ]; then
  printf '%s\n' "Selected Home target: ${3:-saved target, otherwise com.webos.app.home}"

  while :; do
    printf '%s' 'Apply these changes? [y/n]: '
    if ! IFS= read -r answer; then
      printf '\n%s\n' 'Cancelled. No Home integration changes applied.'
      exit 1
    fi
    case "$answer" in
      y|Y) break ;;
      n|N) printf '%s\n' 'Cancelled. No Home integration changes applied.'; exit 0 ;;
      *) printf '%s\n' 'Please answer y or n.' ;;
    esac
  done
fi
[ ! -L "$STATE" ] || exit 1
if [ ! -d "$STATE" ]; then mkdir -m 755 "$STATE" || exit 1; fi
[ "$(stat -c %u "$STATE")" = 0 ] || exit 1
MARKER=/var/run/luma-home
# bootd opens physicalLastSourceAppId from EIM's lastinput at every power-on: Live TV before Luma.
# A read-only copy naming Home is bind-mounted over it (EIM's in-place rewrite then fails
# harmlessly; EIM keeps the real input in memory). bootd reads the file ~14 s into a cold boot,
# before any hook, so the file underneath names Home too.
LASTINPUT=/var/lib/eim/lastinput
PINNED=$STATE/lastinput
luna_setting() {
  /usr/bin/luna-send -n 1 -w 4000 "luna://com.webos.settingsservice/$1" "$2" </dev/null 2>/dev/null
}
pin_lastinput() {
  [ -f "$STATE/startup-home" ] || return 0
  grep -q " $LASTINPUT " /proc/mounts && return 0
  [ -f "$LASTINPUT" ] && [ -f "$PINNED" ] || return 1
  cmp -s "$PINNED" "$LASTINPUT" || cat "$PINNED" >"$LASTINPUT" || return 1
  if ! { mount --bind "$PINNED" "$LASTINPUT" && mount -o remount,ro,bind "$LASTINPUT"; }; then
    umount "$LASTINPUT" 2>/dev/null
    return 1
  fi
}
# The boot fast path uses the JSON prepared when the owner opts in; restoration uses the native
# helper's JSON parser, never a key-order-dependent text substitution.
if [ "$COMMAND" = pin ]; then pin_lastinput; exit; fi
if [ "$COMMAND" = early ] || [ "$COMMAND" = boot ]; then
  # The Home target chosen at enable (luma-helper home); configurations without one use home.
  HOME_ID=$(sed -n 's/^  "homeId": "\([^"]*\)".*/\1/p' "$STATE/state.json" 2>/dev/null)
  case "${HOME_ID:=com.webos.app.home}" in
    com.webos.app.home|com.webos.app.fullhome) ;;
    *) printf '%s\n' "Unsupported Home target: $HOME_ID" >&2; exit 1 ;;
  esac
  EXE=/usr/bin/$HOME_ID
fi
# LG Home keeps the screen for this boot when Homebrew Channel starts in failsafe mode, or when
# the TV went off during the last two cold boots before Luma was up. The next boot tries Luma again.
SKIP=/tmp/luma-home-skip
TRIES=$STATE/boot-tries
failsafe() {
  flag=/var/luna/preferences/webosbrew_failsafe once=/tmp/webosbrew_startup
  [ -e "$flag" ] || return 1
  # Homebrew Channel's startup.sh creates $once first. A normal start sets the flag after it and
  # clears it when done; a flag that is older was left by the previous start and means failsafe.
  [ ! -e "$once" ] || [ "$once" -nt "$flag" ]
}
# This script lives in $STATE, outside the app, so it also runs when Luma is broken or removed.
# With startup-home the TV has no input to open and nothing else opens LG Home: launch it, again
# while LG Home has not logged that it is on screen.
# $1: how many times it had logged that before, so that only a new entry counts.
lg_shown() {
  [ "$(grep -c NL_HOME_SHOWN /var/log/messages 2>/dev/null || true)" -gt "$1" ] 2>/dev/null
}
stop_home() {
  for pid in $(pgrep -f "^$EXE( |\$)"); do kill -9 "$pid" 2>/dev/null; done
}
open_lg() {
  i=0
  while [ $i -eq 0 ] || { [ $i -lt 5 ] && ! lg_shown "$1"; }; do
    # LG Home can hang unseen after a crash of Luma; another launch does not help, a new process does.
    if [ $i -gt 0 ]; then stop_home; sleep 2; fi
    i=$((i + 1))
    luna-send -n 1 -w 4000 luna://com.webos.applicationManager/launch "{\"id\":\"$HOME_ID\"}"
    wait=0
    while [ $wait -lt 12 ] && ! lg_shown "$1"; do wait=$((wait + 1)); sleep 1; done
  done
  shown=no
  if lg_shown "$1"; then shown=yes; fi
  printf '%s early: LG Home shown: %s after %s launches (uptime %s)\n' "$(date)" "$shown" "$i" "$(cut -d' ' -f1 /proc/uptime)" >>"$STATE/boot.log"
}
skip_boot() {
  : >"$SKIP"
  printf '%s early: LG Home for this boot, %s\n' "$(date)" "$1" >>"$STATE/boot.log"
  open_lg 0 </dev/null >/dev/null 2>&1 9>&- &
  exit 1
}
luma_up() {
  grep -q 'first frame' /tmp/luma-home.log 2>/dev/null && pgrep -f "^$EXE( |\$)" >/dev/null
}
# Luma was mounted but is not running: take the mount away and give this boot back to LG Home.
give_back() {
  : >"$SKIP"
  printf '%s early: Luma did not stay up, back to LG Home\n' "$(date)" >>"$STATE/boot.log"
  before=$(grep -c NL_HOME_SHOWN /var/log/messages 2>/dev/null || true)
  stop_home
  umount "$EXE" 2>/dev/null || umount -l "$EXE"
  rm -f "$MARKER" "$MARKER-target"
  stop_home
  sleep 2
  open_lg "${before:-0}"
}
if [ "$COMMAND" = early ]; then
  # From luma-early, ~18 s into a cold boot (see src/bin/luma-early.rs): the executable method's
  # mount without Node, which would cost seconds under boot load. Opens nothing; the key filter
  # launches Home once this succeeded. Any failure leaves the boot hook below to do it.
  exec 9>"$STATE/lock"
  flock -w 10 9 || exit 1
  config=$(cat "$STATE/state.json" 2>/dev/null) || exit 1
  case "$config" in *'"enabled": true'*) ;; *) exit 1 ;; esac
  case "$config" in *'"method": "executable"'*) ;; *) exit 1 ;; esac
  app=$(printf '%s\n' "$config" | sed -n 's/^  "appDir": "\([^"]*\)".*/\1/p')
  [ ! -e "$SKIP" ] || exit 1
  [ -x "$app/luma" ] || skip_boot 'Luma is not installed'
  if failsafe; then skip_boot 'failsafe mode'; fi
  tries=$(cat "$TRIES" 2>/dev/null)
  case "$tries" in ''|*[!0-9]*) tries=0 ;; esac
  if [ "$tries" -ge 2 ]; then
    rm -f "$TRIES"
    skip_boot 'the last two boots ended before Luma was up'
  fi
  if ! grep -q " $EXE " /proc/mounts; then
    # LG's Home, restored from the boot snapshot, still runs LG's program.
    old=$(pgrep -f "^$EXE( |\$)")
    mount --bind "$app/luma" "$EXE" || exit 1
    for pid in $old; do kill "$pid" 2>/dev/null; done
    i=0
    for pid in $old; do
      while [ -d "/proc/$pid" ] && [ $i -lt 20 ]; do i=$((i + 1)); usleep 250000; done
    done
  fi
  [ "$(stat -c '%d %i' "$app/luma")" = "$(stat -c '%d %i' "$EXE")" ] || exit 1
  # Luma registers with SAM under this identity (src/platform.rs), as after the helper's apply.
  printf '%s\n' "$HOME_ID" >"$MARKER-target"
  printf '%s\n' io.github.page437.luma >"$MARKER"
  pin_lastinput || printf '%s early: lastinput not pinned\n' "$(date)" >>"$STATE/boot.log"
  printf '%s early: Luma is Home (uptime %s)\n' "$(date)" "$(cut -d' ' -f1 /proc/uptime)" >>"$STATE/boot.log"
  printf '%s\n' $((tries + 1)) >"$TRIES"
  # Optional: open one app or input once per cold boot, as soon as Luma has drawn. Its id is the
  # only line of $STATE/start-app; Back then leads to Luma.
  start=$(head -n 1 "$STATE/start-app" 2>/dev/null)
  case "$start" in *[!A-Za-z0-9._-]*) start= ;; esac
  (
    i=0
    while [ $i -lt 120 ] && ! grep -q 'first frame' /tmp/luma-home.log 2>/dev/null; do i=$((i + 1)); usleep 250000; done
    if [ -n "$start" ]; then
      luna-send -n 1 -w 5000 luna://com.webos.applicationManager/launch "{\"id\":\"$start\"}"
      printf '%s early: start app %s (uptime %s)\n' "$(date)" "$start" "$(cut -d' ' -f1 /proc/uptime)" >>"$STATE/boot.log"
    fi
    sleep 10
    if ! luma_up; then
      luna-send -n 1 -w 4000 luna://com.webos.applicationManager/launch "{\"id\":\"$HOME_ID\"}"
      sleep 10
    fi
    if luma_up; then rm -f "$TRIES"; else give_back; fi
  ) </dev/null >/dev/null 2>&1 9>&- &
  exit 0
fi
if [ "$COMMAND" = boot ]; then
  [ ! -e "$SKIP" ] || exit 0
  # The early helper has already mounted Luma during this boot.
  if [ -f "$MARKER" ] && grep -q " $EXE " /proc/mounts; then exit 0; fi
  (
    sleep 5
    exec sh "$STATE/home.sh" apply
  ) </dev/null >>"$STATE/boot.log" 2>&1 &
  exit 0
fi
exec 9>"$STATE/lock"
flock -n 9 || { printf '%s\n' 'Luma Home integration is already being changed.' >&2; exit 1; }
if [ "$COMMAND" = enable ]; then rm -f "$SKIP" "$TRIES"; fi
exec "$SCRIPT_DIR/luma-helper" home "$COMMAND" "${2:-$SCRIPT_DIR}" "${3:-}"
