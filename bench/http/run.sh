# usage: hb.sh name command...   (server listens on $PORT)
name=$1; shift; export PORT=$((18000 + RANDOM % 1000))
"$@" >/dev/null 2>&1 & pid=$!; sleep ${WAIT:-0.6}
for mode in keep close; do
  flag=""; [ $mode = close ] && flag=-close
  r=$(timeout 120 /tmp/load -port $PORT -conns ${CONNS:-8} -n ${N:-20000} $flag 2>&1 | tail -1)
  echo "$name $mode: $r"
done
rss=$(awk '/VmHWM/ {print $2}' /proc/$pid/status 2>/dev/null); echo "$name peak_rss_kb $rss"
kill $pid 2>/dev/null; wait $pid 2>/dev/null
