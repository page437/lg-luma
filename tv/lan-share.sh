#!/bin/sh
# Passes the TV's Wi-Fi on through its LAN port, so that one wired device (such as a Raspberry Pi)
# gets its own address in the home network: lan-share.sh on|off|status. Without an argument it runs
# as the boot hook. The hook itself is the saved setting; everything else lives in RAM.
# The TV answers for both sides (proxy ARP), because its kernel has no NAT for this.
HOOK=${LUMA_LAN_HOOK:-/var/lib/webosbrew/init.d/67-luma-lan}
DIR=${LUMA_LAN_DIR:-/tmp/luma-lan}
WIFI=${LUMA_LAN_WIFI:-wlan0}
LAN=${LUMA_LAN_PORT:-eth0}
DHCP=${LUMA_LAN_DHCP:-udhcpd}
SELF=$0
NET=/proc/sys/net/ipv4

address() { ip -4 -o addr show dev "$WIFI" | sed -n 's/.* inet \([0-9.]*\)\/24.*/\1/p' | head -n 1; }
router() { ip -4 route show default dev "$WIFI" | sed -n 's/.*via \([0-9.]*\).*/\1/p' | head -n 1; }
plugged() { [ "$(cat "/sys/class/net/$LAN/carrier" 2>/dev/null)" = 1 ]; }
enabled() { [ -L "$HOOK" ]; }
answers() { ping -c 1 -W "${2:-1}" "$1" >/dev/null 2>&1; }

withdraw() {
  [ -f "$DIR/active" ] || return 0
  [ ! -s "$DIR/dhcp.pid" ] || kill "$(cat "$DIR/dhcp.pid")" 2>/dev/null
  ip route del "$client/32" dev "$LAN" 2>/dev/null
  ip addr del "$me/32" dev "$LAN" 2>/dev/null
  echo 0 >"$NET/conf/$WIFI/proxy_arp"
  echo 0 >"$NET/conf/$LAN/proxy_arp"
  cat "$DIR/forward" >"$NET/ip_forward"
  rm -f "$DIR/active" "$DIR/dhcp.pid" "$DIR/leases"
}

# Succeeds only if sharing is safe and has started.
offer() {
  me=$(address)
  gateway=$(router)
  [ -n "$me" ] && [ -n "$gateway" ] && answers "$gateway" || return 1
  # An address from someone else's DHCP means that the cable leads to a router, not to a device.
  ip -4 -o addr show dev "$LAN" | grep -vE " inet (169\.254\.|$me/32 )" | grep -q ' inet ' && return 1
  # Never hand out addresses on a cable that already reaches the home network.
  ip addr add "$me/32" dev "$LAN" 2>/dev/null
  if arping -c 2 -w 2 -I "$LAN" -s "$me" "$gateway" >/dev/null 2>&1; then
    ip addr del "$me/32" dev "$LAN" 2>/dev/null
    return 1
  fi
  client=
  for last in 240 241 242 243 244 245; do
    [ "$me" != "${gateway%.*}.$last" ] || continue
    answers "${gateway%.*}.$last" || { client=${gateway%.*}.$last; break; }
  done
  if [ -z "$client" ]; then
    ip addr del "$me/32" dev "$LAN" 2>/dev/null
    return 1
  fi
  cat "$NET/ip_forward" >"$DIR/forward"
  : >"$DIR/leases"
  cat >"$DIR/dhcp.conf" <<CONF
start $client
end $client
interface $LAN
max_leases 1
lease_file $DIR/leases
pidfile $DIR/udhcpd.pid
option subnet 255.255.255.0
option router $gateway
option dns $gateway
option lease 3600
CONF
  echo "$client" >"$DIR/active"
}

# The TV manages its LAN port itself and likes to tidy up there, so check again and again.
keep() {
  ip -4 -o addr show dev "$LAN" | grep -q " $me/32 " || ip addr add "$me/32" dev "$LAN" 2>/dev/null
  ip -4 route show "$client" | grep -q "dev $LAN" ||
    ip route replace "$client/32" dev "$LAN" src "$me" 2>/dev/null
  # If the TV takes the wired device for its way to the internet, give that back to the Wi-Fi.
  if ! ip -4 route show default | head -n 1 | grep -q "dev $WIFI"; then
    ip route del default dev "$LAN" 2>/dev/null
    ip route replace default via "$gateway" dev "$WIFI" 2>/dev/null
  fi
  for flag in "$NET/ip_forward" "$NET/conf/$WIFI/proxy_arp" "$NET/conf/$LAN/proxy_arp"; do
    [ "$(cat "$flag")" = 1 ] || echo 1 >"$flag"
  done
  # BusyBox reports an empty process number as running.
  if [ ! -s "$DIR/dhcp.pid" ] || ! kill -0 "$(cat "$DIR/dhcp.pid")" 2>/dev/null; then
    $DHCP -f "$DIR/dhcp.conf" >/dev/null 2>&1 9>&- &
    echo $! >"$DIR/dhcp.pid"
  fi
}

work() {
  umask 077
  mkdir -p "$DIR" || exit 1
  exec 9>"$DIR/lock"
  # The previous worker may still be cleaning up.
  flock -w 10 9 || exit 0
  echo $$ >"$DIR/pid"
  trap 'withdraw; rm -f "$DIR/pid"; exit 0' TERM INT
  misses=0
  while enabled; do
    if [ ! -f "$DIR/active" ]; then
      ip link set "$LAN" up 2>/dev/null
      if plugged && offer; then misses=0; else sleep 3; fi
    elif ! plugged || [ "$(address)" != "$me" ] || [ $misses -ge "${LUMA_LAN_PATIENCE:-10}" ]; then
      withdraw
    else
      keep
      if answers "$gateway" 2; then misses=0; else misses=$((misses + 1)); fi
      sleep 2
    fi
  done
  withdraw
  rm -f "$DIR/pid"
}

background() { setsid sh "$SELF" work </dev/null >/dev/null 2>&1 & }

status() {
  on=false
  device=
  if enabled; then
    on=true
    device=$(cat "$DIR/active" 2>/dev/null)
    [ -z "$device" ] || answers "$device" || device=
  fi
  printf '{"returnValue":true,"on":%s,"device":"%s"}\n' "$on" "$device"
}

case "${1:-boot}" in
  work) work ;;
  boot) enabled && background ;;
  status) status ;;
  on)
    mkdir -p "${HOOK%/*}" && ln -sf "$(readlink -f "$SELF")" "$HOOK" || exit 1
    background
    status ;;
  off)
    rm -f "$HOOK" || exit 1
    [ ! -s "$DIR/pid" ] || kill "$(cat "$DIR/pid")" 2>/dev/null
    status ;;
  *)
    echo 'Usage: lan-share.sh on|off|status' >&2
    exit 1 ;;
esac
