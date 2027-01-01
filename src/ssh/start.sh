set -e
PATH="$HOME/.local/bin:/usr/local/bin:$PATH"
if command -v hexu >/dev/null 2>&1; then
  hexu start
elif command -v hexu-server >/dev/null 2>&1; then
  hexu-server daemon start
elif command -v hexud >/dev/null 2>&1; then
  hexud daemon start
elif command -v paseo >/dev/null 2>&1; then
  paseo daemon start
else
  echo "hexu-server was not found after install" >&2
  exit 1
fi
