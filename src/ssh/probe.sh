PATH="$HOME/.local/bin:/usr/local/bin:$PATH"
PASEO_BIN=$(command -v hexu-server 2>/dev/null || command -v hexud 2>/dev/null || command -v paseo 2>/dev/null || true)
HEXU_BIN=$(command -v hexu 2>/dev/null || true)
PORT=6767
CONFIG="$HOME/.hexu/server/paseo/config.json"
[ -f "$CONFIG" ] || CONFIG="$HOME/.paseo/config.json"
if [ -f "$CONFIG" ]; then
  CFG_PORT=$(sed -n 's/.*"listen"[[:space:]]*:[[:space:]]*"[^"]*:\([0-9][0-9]*\)".*/\1/p' "$CONFIG" | head -n 1)
  [ -n "$CFG_PORT" ] && PORT="$CFG_PORT"
fi
HEALTH=""
if command -v curl >/dev/null 2>&1; then
  HEALTH=$(curl -fsS --max-time 2 "http://127.0.0.1:${PORT}/api/health" 2>/dev/null || true)
elif command -v wget >/dev/null 2>&1; then
  HEALTH=$(wget -qO- -T 2 "http://127.0.0.1:${PORT}/api/health" 2>/dev/null || true)
fi
RUNNING=0
[ -n "$HEALTH" ] && RUNNING=1
if [ "$RUNNING" = "0" ] && [ -n "$PASEO_BIN" ]; then
  if "$PASEO_BIN" daemon status --json 2>/dev/null | grep -q '"running"[[:space:]]*:[[:space:]]*true'; then
    RUNNING=1
  fi
fi
HOST_NAME=$(hostname 2>/dev/null || true)
printf "PASEO_BIN=%s\nTP_BIN=%s\nPORT=%s\nRUNNING=%s\nHOSTNAME=%s\nHEALTH=%s\n" "$PASEO_BIN" "$HEXU_BIN" "$PORT" "$RUNNING" "$HOST_NAME" "$HEALTH"
