set -e
PATH="$HOME/.local/bin:/usr/local/bin:$PATH"
if command -v curl >/dev/null 2>&1; then
  curl -fsSL https://raw.githubusercontent.com/hexuai/hexu/main/install.sh | sh
elif command -v wget >/dev/null 2>&1; then
  wget -qO- https://raw.githubusercontent.com/hexuai/hexu/main/install.sh | sh
else
  echo "curl or wget is required to bootstrap hexu on the remote host" >&2
  exit 1
fi
