#!/usr/bin/env bash
#
# Stress test for the /textgen/summarize Lambda endpoint.
# Fires concurrent requests with slightly varied bodies.
#
# Usage:
#   ./stress_test.sh [total_requests] [concurrency] [api_key]
#
# Env vars (override defaults):
#   URL            - endpoint URL
#   TOTAL_REQUESTS - number of requests to send (default 100)
#   CONCURRENCY    - max requests in flight at once (default 10)
#   API_KEY        - X-API-Key header value (default "x")

set -euo pipefail

URL="${URL:-http://localhost:8080/textgen/summarize}"
TOTAL_REQUESTS="${1:-${TOTAL_REQUESTS:-300}}"
CONCURRENCY="${2:-${CONCURRENCY:-50}}"
API_KEY="${3:-${API_KEY:-x}}"

RESULTS_DIR="$(mktemp -d)"
trap 'rm -rf "$RESULTS_DIR"' EXIT

# Word pool used to build slightly-varied input strings per request.
WORDS=(string dog cat house river mountain code test proxy lambda cloud
       ocean forest robot planet garden bridge castle rocket tunnel)

random_sentence() {
  local n=$(( (RANDOM % 8) + 3 ))
  local out=""
  for ((i = 0; i < n; i++)); do
    out+="${WORDS[RANDOM % ${#WORDS[@]}]} "
  done
  echo "${out% }"
}

send_request() {
  local id="$1"
  local body
  body=$(printf '["%s", "%s"]' "$(random_sentence)" "$(random_sentence)")

  local start end status
  start=$(date +%s.%N)
  status=$(curl -s -o "$RESULTS_DIR/body_$id.json" -w '%{http_code}' \
    -X POST "$URL" \
    -H 'accept: */*' \
    -H "X-API-Key: $API_KEY" \
    -H 'Content-Type: application/json' \
    -d "$body")
  end=$(date +%s.%N)

  printf '%s %s %.3f\n' "$id" "$status" "$(echo "$end - $start" | bc)" \
    >> "$RESULTS_DIR/timings.log"
}

echo "Target:      $URL"
echo "Requests:    $TOTAL_REQUESTS"
echo "Concurrency: $CONCURRENCY"
echo "Starting..."
echo

overall_start=$(date +%s.%N)

for ((i = 1; i <= TOTAL_REQUESTS; i++)); do
  while (( $(jobs -rp | wc -l) >= CONCURRENCY )); do
    sleep 0.05
  done
  send_request "$i" &
done
wait

overall_end=$(date +%s.%N)
total_time=$(echo "$overall_end - $overall_start" | bc)

echo "Done in ${total_time}s"
echo

if [[ -f "$RESULTS_DIR/timings.log" ]]; then
  echo "--- Status code breakdown ---"
  awk '{print $2}' "$RESULTS_DIR/timings.log" | sort | uniq -c | sort -rn

  echo
  echo "--- Latency (seconds) ---"
  awk '{print $3}' "$RESULTS_DIR/timings.log" | sort -n | awk '
    { a[NR] = $1; sum += $1 }
    END {
      n = NR
      printf "count: %d\n", n
      printf "min:   %.3f\n", a[1]
      printf "max:   %.3f\n", a[n]
      printf "avg:   %.3f\n", sum / n
      printf "p50:   %.3f\n", a[int(n * 0.50) + 1 > n ? n : int(n * 0.50) + 1]
      printf "p95:   %.3f\n", a[int(n * 0.95) + 1 > n ? n : int(n * 0.95) + 1]
      printf "p99:   %.3f\n", a[int(n * 0.99) + 1 > n ? n : int(n * 0.99) + 1]
    }'

  echo
  failures=$(awk '$2 !~ /^2/ {print}' "$RESULTS_DIR/timings.log" | wc -l | tr -d ' ')
  if [[ "$failures" -gt 0 ]]; then
    echo "--- $failures failed request(s) ---"
    awk '$2 !~ /^2/ {print "request " $1 " -> HTTP " $2}' "$RESULTS_DIR/timings.log"
  fi
fi
