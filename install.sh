#!/bin/sh
set -eu

CLI_REPO="${HEXU_CLI_REPO:-${HEXU_REPO:-hexuai/hexu-cli}}"
UI_REPO="${HEXU_UI_REPO:-${HEXU_REPO:-hexuai/hexu-ui}}"
# Has the macOS app. Its release hexu-packages-v1.2.3 is made from hexu-ui-v1.2.3.
PACKAGES_REPO="${HEXU_PACKAGES_REPO:-${HEXU_REPO:-hexuai/hexu}}"
SERVER_REPO="${HEXU_SERVER_REPO:-${HEXU_REPO:-hexuai/hexu-server}}"
default_prefix="$HOME/.local"
PREFIX="${HEXU_PREFIX:-$default_prefix}"
case "$PREFIX" in
  /*) ;;
  *) PREFIX="$(pwd -P)/$PREFIX" ;;
esac
BIN_DIR="$PREFIX/bin"

os="$(uname -s)"
arch="$(uname -m)"

case "$os/$arch" in
  Linux/x86_64|Linux/amd64)
    host="linux-x64"
    ;;
  Darwin/arm64)
    host="darwin-arm64"
    ;;
  Darwin/x86_64)
    host="darwin-x64"
    ;;
  MINGW*/*|MSYS*/*|CYGWIN*/*)
    printf 'On Windows, download and run hexu-installer-windows-x64.exe from https://github.com/hexuai/hexu/releases\n' >&2
    exit 1
    ;;
  *)
    printf 'Unsupported platform: %s/%s (releases are for Linux x86_64, macOS and Windows x64)\n' "$os" "$arch" >&2
    exit 1
    ;;
esac

if ! command -v curl >/dev/null 2>&1; then
  printf 'curl is required to install hexu\n' >&2
  exit 1
fi

if command -v sha256sum >/dev/null 2>&1; then
  sha256_check() { sha256sum -c "$1"; }
elif command -v shasum >/dev/null 2>&1; then
  sha256_check() { shasum -a 256 -c "$1"; }
else
  printf 'sha256sum or shasum is required to verify the download\n' >&2
  exit 1
fi

github_base="${HEXU_GITHUB:-https://github.com}"
github_base="${github_base%/}"
if [ "$github_base" = "https://github.com" ]; then
  api_base="https://api.github.com"
else
  api_base="$github_base"
fi

tmp_dir="$(mktemp -d)"
new_hexu="$BIN_DIR/.hexu.$$"
new_app=""
old_app=""
app_target=""
disk=""
cleanup() {
  if [ -n "$disk" ]; then hdiutil detach -quiet -force "$disk" </dev/null || true; fi
  if [ -n "$old_app" ] && [ -n "$app_target" ] && [ -d "$old_app" ] && [ ! -e "$app_target" ]; then
    mv "$old_app" "$app_target" || true
  fi
  rm -rf "$tmp_dir" "$new_hexu"
  if [ -n "$new_app" ]; then rm -rf "$new_app"; fi
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# curl that gives up on a server that stalls, and retries timeouts and server errors.
fetch_url() {
  curl --connect-timeout 20 --speed-limit 1 --speed-time 60 --retry 3 --retry-delay 1 "$@"
}

# Says what to do about HTTP status $1. 000 means that no answer came.
explain() {
  case "$1" in
    000) printf 'Could not reach %s. Check your internet connection or proxy, then run the installer again.\n' "$github_base" >&2 ;;
    403 | 429) printf 'GitHub is limiting requests from this network (HTTP %s). Wait a few minutes, then run the installer again.\n' "$1" >&2 ;;
    *) printf 'GitHub could not serve the request (HTTP %s). Run the installer again in a few minutes.\n' "$1" >&2 ;;
  esac
}

repo_cache_key() {
  printf '%s' "$1" | tr '/.' '__'
}

# Prints the tag that $1/releases/latest redirects to, or nothing if unavailable.
latest_tag_for() {
  latest_url="$github_base/$1/releases/latest"
  tag="$(fetch_url -fsS -o /dev/null -w '%{redirect_url}' "$latest_url" 2>/dev/null || true)"
  tag="${tag##*/releases/tag/}"
  case "$tag" in
    '' | */*) return 0 ;;
  esac
  printf '%s\n' "$tag"
}

# Tests a release URL and surfaces errors other than a missing file.
probe_url() {
  file_url="$1"
  shift
  code="$(fetch_url -sSL -o /dev/null -w '%{http_code}' "$@" "$file_url")" || {
    explain 000
    exit 1
  }
  case "$code" in
    200) return 0 ;;
    404) return 1 ;;
  esac
  printf '%s: HTTP %s\n' "$file_url" "$code" >&2
  explain "$code"
  exit 1
}

has_file() {
  probe_url "$github_base/$1/releases/download/$2/$3.sha256"
}

# A checksum can be published before the download itself.
has_download() {
  probe_url "$github_base/$1/releases/download/$2/$3" --head && has_file "$@"
}

# Prints the newest non-draft, non-prerelease tag in repo $1 containing asset $2 for track $3
# from GitHub's releases API, or nothing when the API is unavailable or no matching release exists.
api_release_with() {
  repo="$1"
  target_asset="$2"
  track="$3"
  key="$(repo_cache_key "$repo")"
  cache_json="$tmp_dir/releases.$key.json"
  cache_done="$tmp_dir/releases.$key.done"
  if [ ! -f "$cache_done" ]; then
    fetch_url -fsSL \
      -H 'Accept: application/vnd.github+json' \
      -H 'User-Agent: hexu-install' \
      "$api_base/repos/$repo/releases?per_page=100" \
      -o "$cache_json" 2>/dev/null || rm -f "$cache_json"
    : >"$cache_done"
  fi
  if [ ! -s "$cache_json" ]; then
    return 0
  fi
  awk -v target="$target_asset" -v track="$track" '
    function matches_track(tag) {
      if (track == "hexu") return tag ~ /^hexu-v[0-9]+\.[0-9]+\.[0-9]+(-[1-9][0-9]*)?$/
      if (track == "packages") return tag ~ /^hexu-packages-v[0-9]+\.[0-9]+\.[0-9]+(-[1-9][0-9]*)?$/
      if (track == "ui") return tag ~ /^(hexu-ui-v|v)[0-9]/
      return tag ~ /^(hexu-server-v|v)[0-9]/
    }
    function cmp_tag(a, b,   ta, tb, na, nb, ia, ib, i, lim, va, vb, an, bn) {
      ta = (a ~ /^hexu-(v|ui-v|server-v)/) ? 1 : 0
      tb = (b ~ /^hexu-(v|ui-v|server-v)/) ? 1 : 0
      if (ta != tb) return ta - tb
      na = split(a, ia, /[^0-9]+/)
      nb = split(b, ib, /[^0-9]+/)
      va = 0
      for (i = 1; i <= na; i++) if (ia[i] != "") { va++; an[va] = ia[i] + 0 }
      vb = 0
      for (i = 1; i <= nb; i++) if (ib[i] != "") { vb++; bn[vb] = ib[i] + 0 }
      lim = (va < vb) ? va : vb
      for (i = 1; i <= lim; i++) if (an[i] != bn[i]) return an[i] - bn[i]
      return va - vb
    }
    BEGIN {
      in_str = 0; esc = 0; str = ""
      in_bare = 0; bare = ""
      depth = 0; arr_depth = 0; expect_val = 0
      key1 = ""; key2 = ""
      in_assets = 0; assets_arr_depth = 0
      tag = ""; draft = 0; prerelease = 0; has_asset = 0
      best = ""
    }
    {
      line = $0 "\n"
      n = length(line)
      for (i = 1; i <= n; i++) {
        c = substr(line, i, 1)
        if (in_str) {
          if (esc) { str = str c; esc = 0; continue }
          if (c == "\\") { esc = 1; continue }
          if (c == "\"") {
            if (expect_val) {
              if (depth == 1 && key1 == "tag_name") tag = str
              else if (in_assets && depth == 2 && key2 == "name" && str == target) has_asset = 1
              expect_val = 0
            } else {
              if (depth == 1) key1 = str
              else if (depth == 2) key2 = str
            }
            in_str = 0; str = ""
          } else {
            str = str c
          }
          continue
        }
        if (in_bare) {
          if (c ~ /[A-Za-z0-9._+-]/) { bare = bare c; continue }
          if (expect_val && depth == 1) {
            if (key1 == "draft" && bare == "true") draft = 1
            else if (key1 == "prerelease" && bare == "true") prerelease = 1
          }
          expect_val = 0; in_bare = 0; bare = ""
        }
        if (c == "\"") { in_str = 1; str = ""; esc = 0 }
        else if (c == ":") { expect_val = 1 }
        else if (c == "{") {
          depth++
          if (depth == 1) { tag = ""; draft = 0; prerelease = 0; has_asset = 0; key1 = "" }
          else if (depth == 2) { key2 = "" }
          expect_val = 0
        } else if (c == "}") {
          if (depth == 1) {
            if (!draft && !prerelease && has_asset && matches_track(tag) && tag ~ /^[A-Za-z0-9._-]+$/) {
              if (best == "" || cmp_tag(tag, best) > 0) best = tag
            }
          }
          depth--
          expect_val = 0
        } else if (c == "[") {
          arr_depth++
          if (depth == 1 && expect_val && key1 == "assets") {
            in_assets = 1; assets_arr_depth = arr_depth
          }
          expect_val = 0
        } else if (c == "]") {
          if (in_assets && arr_depth == assets_arr_depth) in_assets = 0
          arr_depth--
          expect_val = 0
        } else if (c == ",") { expect_val = 0 }
        else if (c ~ /[A-Za-z0-9._+-]/) { in_bare = 1; bare = c }
      }
    }
    END { if (best != "") print best }
  ' "$cache_json"
}

# Succeeds if release tag $1 is strictly newer than $2 (dedicated component tags sort ahead of v*-hexu-*).
tag_is_newer() {
  awk -v a="$1" -v b="$2" '
    BEGIN {
      ta = (index(a, "hexu-ui-v") == 1 || index(a, "hexu-server-v") == 1) ? 1 : 0
      tb = (index(b, "hexu-ui-v") == 1 || index(b, "hexu-server-v") == 1) ? 1 : 0
      if (ta != tb) exit (ta > tb ? 0 : 1)
      na = split(a, ia, /[^0-9]+/)
      nb = split(b, ib, /[^0-9]+/)
      va = 0; for (i = 1; i <= na; i++) if (ia[i] != "") { va++; an[va] = ia[i] + 0 }
      vb = 0; for (i = 1; i <= nb; i++) if (ib[i] != "") { vb++; bn[vb] = ib[i] + 0 }
      lim = (va < vb) ? va : vb
      for (i = 1; i <= lim; i++) if (an[i] != bn[i]) exit (an[i] > bn[i] ? 0 : 1)
      exit (va > vb ? 0 : 1)
    }
  '
}

# Prints the repository and tag that have package $2 of the hexu-ui release $1, or nothing.
# Releases of hexu-ui up to 1.1.17 have packages of their own.
package_source() {
  case "$1" in
    hexu-ui-v*)
      ps_tag="hexu-packages-v${1#hexu-ui-v}"
      if has_download "$PACKAGES_REPO" "$ps_tag" "$2"; then
        printf '%s %s\n' "$PACKAGES_REPO" "$ps_tag"
        return
      fi
      ;;
  esac
  if has_download "$UI_REPO" "$1" "$2"; then printf '%s %s\n' "$UI_REPO" "$1"; fi
}

# Whether the release $2 in repo $1 has file $3 for track $4. Packages of hexu-ui can be in another repo.
release_has() {
  if [ "$4" != ui ]; then
    has_download "$1" "$2" "$3"
    return
  fi
  rh_source="$(package_source "$2" "$3")" || exit 1
  [ -n "$rh_source" ]
}

# Prints the latest release in repo $1 (starting from latest tag $2) that has file $3 for track $4.
# On macOS, assets can arrive later than Linux/Windows or never, so older releases are checked via Atom.
release_with() {
  rw_repo="$1"
  rw_latest="$2"
  rw_asset="$3"
  rw_track="$4"
  if [ -n "$rw_latest" ] && release_has "$rw_repo" "$rw_latest" "$rw_asset" "$rw_track"; then
    printf '%s\n' "$rw_latest"
    return
  fi
  if [ "$os" != Darwin ] || [ -z "$rw_latest" ]; then return; fi
  rw_key="$(repo_cache_key "$rw_repo")"
  rw_atom="$tmp_dir/releases.$rw_key.atom"
  if [ ! -f "$rw_atom" ]; then
    fetch_url -fsSL "$github_base/$rw_repo/releases.atom" -o "$rw_atom" || {
      explain 000
      exit 1
    }
  fi
  seen=""
  for tag in $(sed -n 's|.*href="[^"]*/releases/tag/\([A-Za-z0-9._-]*\)".*|\1|p' "$rw_atom"); do
    if [ "$tag" = "$rw_latest" ]; then seen=1; continue; fi
    case "$rw_track:$tag" in
      hexu:hexu-v*|hexu:v*) ;;
      ui:hexu-ui-v*|ui:v*) ;;
      server:hexu-server-v*|server:v*) ;;
      *) continue ;;
    esac
    if [ -n "$seen" ] && release_has "$rw_repo" "$tag" "$rw_asset" "$rw_track"; then
      printf '%s\n' "$tag"
      return
    fi
  done
}

# Prefer dedicated releases via API and fall back to /releases/latest (and Atom on macOS).
component_release_with() {
  api_tag="$(api_release_with "$1" "$3" "$4")"
  if [ -n "$api_tag" ] && release_has "$1" "$api_tag" "$3" "$4"; then
    printf '%s\n' "$api_tag"
    return
  fi
  release_with "$1" "$2" "$3" "$4"
}

# Prints the newest hexu-ui release that has package $1, as a tag of hexu-ui.
package_release_with() {
  packages_tag="$(api_release_with "$PACKAGES_REPO" "$1" packages)"
  own_tag="$(api_release_with "$UI_REPO" "$1" ui)"
  found_tag=""
  if [ -n "$packages_tag" ]; then
    found_tag="hexu-ui-v${packages_tag#hexu-packages-v}"
    if [ -n "$own_tag" ] && tag_is_newer "$own_tag" "$found_tag"; then found_tag="$own_tag"; fi
  elif [ -s "$tmp_dir/releases.$(repo_cache_key "$PACKAGES_REPO").json" ]; then
    found_tag="$own_tag"
  fi
  if [ -n "$found_tag" ] && release_has "$UI_REPO" "$found_tag" "$1" ui; then
    printf '%s\n' "$found_tag"
    return
  fi
  # Without the list of packages, own_tag can be outdated. Look from the latest hexu-ui on.
  release_with "$UI_REPO" "$(latest_tag_for "$UI_REPO")" "$1" ui
}

# Downloads file $3 of release $2 from repo $1 into $tmp_dir and checks its SHA-256 sum.
# A broken or damaged download is tried again from the start.
fetch() {
  printf 'Downloading %s from %s...\n' "$3" "$2"
  for attempt in 1 2 3; do
    curl -fsSL --connect-timeout 20 --speed-limit 1 --speed-time 60 \
      "$github_base/$1/releases/download/$2/$3" -o "$tmp_dir/$3" &&
      fetch_url -fsSL "$github_base/$1/releases/download/$2/$3.sha256" -o "$tmp_dir/$3.sha256" &&
      (cd "$tmp_dir" && sha256_check "$3.sha256") &&
      return 0
    if [ "$attempt" != 3 ]; then
      printf 'Download of %s failed, trying again...\n' "$3" >&2
      sleep 1
    fi
  done
  printf 'Could not download %s. Check your internet connection or proxy, then run the installer again.\n' "$3" >&2
  return 1
}

installed_mac_app_tag() {
  [ -x "$1/Contents/MacOS/hexu-ui" ] || return 1
  bundle_version="$(plutil -extract CFBundleShortVersionString raw -o - "$1/Contents/Info.plist" 2>/dev/null)" || return 1
  printf '%s\n' "$bundle_version" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+$' || return 1
  bundle_tag="hexu-ui-v$bundle_version"

  # A receipt can supply the release revision when it describes this bundle.
  if [ -f "$2" ] && [ "$(plutil -extract path raw -o - "$2" 2>/dev/null)" = "$1" ]; then
    receipt_tag="$(plutil -extract tag raw -o - "$2" 2>/dev/null || true)"
    case "$receipt_tag" in
      "$bundle_tag"-[1-9]*)
        revision="${receipt_tag#"$bundle_tag"-}"
        case "$revision" in *[!0-9]*) ;; *) bundle_tag="$receipt_tag" ;; esac
        ;;
    esac
  fi
  printf '%s\n' "$bundle_tag"
}

find_app_backup() {
  for backup in "$1"/.hexu.app.*.old "$1"/.hexu.app.old.*; do
    executable="$backup/Contents/MacOS/hexu-ui"
    if [ ! -L "$backup" ] && [ -f "$executable" ] && [ -x "$executable" ]; then
      printf '%s\n' "$backup"
      return 0
    fi
  done
  return 1
}

# Installs hexu.app into /Applications (or ~/Applications if not writable).
install_app() {
  system_apps="${HEXU_SYSTEM_APPLICATIONS:-/Applications}"
  recovery_app=""
  if [ -d "$HOME/Applications/hexu.app" ]; then
    folder="$HOME/Applications"
  elif [ -d "$system_apps/hexu.app" ]; then
    folder="$system_apps"
  elif recovery_app="$(find_app_backup "$HOME/Applications")"; then
    folder="$HOME/Applications"
  elif recovery_app="$(find_app_backup "$system_apps")"; then
    folder="$system_apps"
  elif [ -d "$system_apps" ] && [ -w "$system_apps" ]; then
    folder="$system_apps"
  else
    folder="$HOME/Applications"
  fi
  app="$folder/hexu.app"
  if [ -n "$recovery_app" ]; then mv "$recovery_app" "$app" || return 1; fi

  image=hexu-ui-macos.dmg
  record="$PREFIX/opt/hexu/hexu-ui-macos.json"
  app_tag="$(package_release_with "$image")" || return 1
  installed_app_tag="$(installed_mac_app_tag "$app" "$record" || true)"
  if [ -n "$installed_app_tag" ] && { [ -z "$app_tag" ] || tag_is_newer "$installed_app_tag" "$app_tag"; }; then
    printf 'Keeping installed desktop app %s in %s.\n' "$installed_app_tag" "$app"
    return 0
  fi
  if [ -z "$app_tag" ]; then
    printf 'No release has hexu-ui for macOS yet. Run this script again later.\n' >&2
    return 1
  fi
  app_source="$(package_source "$app_tag" "$image")" || return 1
  fetch "${app_source% *}" "${app_source#* }" "$image" || return 1

  app_target="$app"
  mkdir -p "$folder" "$tmp_dir/disk" || return 1
  new_app="$folder/.hexu.app.$$"
  disk="$tmp_dir/disk"
  if ! hdiutil attach -quiet -nobrowse -readonly -noautoopen -mountpoint "$disk" "$tmp_dir/$image" </dev/null; then
    disk=""
    return 1
  fi
  if [ ! -d "$disk/hexu.app" ]; then
    printf 'Disk image %s does not contain hexu.app\n' "$image" >&2
    return 1
  fi
  ditto "$disk/hexu.app" "$new_app" || return 1
  hdiutil detach -quiet -force "$disk" </dev/null || true
  disk=""
  if ! "$new_app/Contents/MacOS/hexu-ui" --version </dev/null >/dev/null; then
    printf 'hexu does not start on this Mac. It needs macOS 13 or newer.\n' >&2
    return 1
  fi
  old_app=""
  if [ -d "$app" ]; then
    old_app="$folder/.hexu.app.$$.old"
    mv "$app" "$old_app" || return 1
  fi
  if ! mv "$new_app" "$app"; then
    if [ -n "$old_app" ] && [ -d "$old_app" ]; then mv "$old_app" "$app" || true; fi
    return 1
  fi
  new_app=""
  if [ -n "$old_app" ]; then
    rm -rf "$old_app" || true
    old_app=""
  fi
  app_target=""

  # Tells hexu which release the app is from.
  record_tmp="$record.$$.tmp"
  path="$(printf '%s' "$app" | sed 's/[\\"]/\\&/g')"
  read -r sum _ <"$tmp_dir/$image.sha256"
  mkdir -p "${record%/*}" &&
    printf '{"tag":"%s","sha256":"%s","path":"%s"}\n' "$app_tag" "$sum" "$path" >"$record_tmp" &&
    mv "$record_tmp" "$record" || { rm -f "$record_tmp"; return 1; }
  printf 'Installed hexu %s in %s\n' "$app_tag" "$app"
}

installed_cli_tag() {
  [ -x "$BIN_DIR/hexu" ] || return 1
  current_version="$("$BIN_DIR/hexu" --version </dev/null 2>/dev/null)" || return 1
  current_version="${current_version#hexu-v}"
  case "$current_version" in *[!0-9.-]*) return 1 ;; esac
  printf '%s\n' "$current_version" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+(-[1-9][0-9]*)?$' || return 1
  printf 'hexu-v%s\n' "$current_version"
}

cli_latest="$(latest_tag_for "$CLI_REPO")"
asset="hexu-$host"
hexu_tag="$(component_release_with "$CLI_REPO" "$cli_latest" "$asset" "hexu")"
current_cli_tag="$(installed_cli_tag || true)"
if [ -n "$current_cli_tag" ] && { [ -z "$hexu_tag" ] || tag_is_newer "$current_cli_tag" "$hexu_tag"; }; then
  printf 'Keeping installed CLI %s in %s.\n' "$current_cli_tag" "$BIN_DIR"
elif [ -z "$hexu_tag" ]; then
  if [ -z "$cli_latest" ]; then
    code="$(curl -sS -o /dev/null -w '%{http_code}' --connect-timeout 20 --max-time 30 \
      "$github_base/$CLI_REPO/releases/latest" 2>/dev/null)" || code=000
    case "$code" in
      200 | 302 | 404) printf 'No release found at %s/%s/releases/latest\n' "$github_base" "$CLI_REPO" >&2 ;;
      *) explain "$code" ;;
    esac
  else
    printf 'No release has %s yet\n' "$asset" >&2
  fi
  exit 1
else
  fetch "$CLI_REPO" "$hexu_tag" "$asset"
  mkdir -p "$BIN_DIR"
  install -m 755 "$tmp_dir/$asset" "$new_hexu"
  mv -f "$new_hexu" "$BIN_DIR/hexu"
fi

app_missing=""
if [ "$os" = Darwin ] && ! install_app; then app_missing=1; fi

ui_left_out() {
  printf 'Warning: hexu-ui was not updated. The rest is installed; run this script again to retry.\n' >&2
}

# Ensures a fresh Linux x64 install gets the latest hexu-ui-v* release from hexuai/hexu-ui.
install_newer_linux_ui() {
  ui_asset="hexu-ui-linux-x64"
  ui_tag="$(api_release_with "$UI_REPO" "$ui_asset" "ui")"
  if [ -z "$ui_tag" ]; then
    ui_tag="$(latest_tag_for "$UI_REPO")"
  fi
  if [ -z "$ui_tag" ]; then
    return 0
  fi
  ui_dir="$PREFIX/opt/hexu/current"
  if [ ! -d "$ui_dir" ]; then
    [ -n "$daemon_missing" ] || return 0
    ui_dir="$PREFIX/opt/hexu/hexu-ui"
  fi
  installed_ui_tag=""
  if [ -f "$ui_dir/.hexu-ui-tag" ]; then
    installed_ui_tag="$(tr -d '\r\n' < "$ui_dir/.hexu-ui-tag")"
  fi
  if [ "$installed_ui_tag" = "$ui_tag" ]; then
    return 0
  fi
  if [ -n "$installed_ui_tag" ] && ! tag_is_newer "$ui_tag" "$installed_ui_tag"; then
    return 0
  fi
  if ! has_file "$UI_REPO" "$ui_tag" "$ui_asset"; then
    return 0
  fi
  fetch "$UI_REPO" "$ui_tag" "$ui_asset" || {
    ui_left_out
    return 0
  }
  mkdir -p "$ui_dir"
  staged_ui="$ui_dir/.hexu-ui.$$.new"
  # Run it where it will live: /tmp can be mounted noexec.
  cp "$tmp_dir/$ui_asset" "$staged_ui" && chmod 755 "$staged_ui" &&
    "$staged_ui" --version </dev/null >/dev/null 2>&1 &&
    mv -f "$staged_ui" "$ui_dir/hexu-ui" || {
    rm -f "$staged_ui"
    rmdir "$PREFIX/opt/hexu/hexu-ui" 2>/dev/null || true
    printf 'Warning: hexu-ui %s does not run on this system (it needs glibc 2.28 or newer and desktop libraries).\n' "$ui_tag" >&2
    ui_left_out
    return 0
  }
  printf '%s\n' "$ui_tag" > "$ui_dir/.hexu-ui-tag"
  if [ ! -e "$BIN_DIR/hexu-ui" ] || [ -L "$BIN_DIR/hexu-ui" ]; then
    ln -sf "$ui_dir/hexu-ui" "$BIN_DIR/hexu-ui"
  fi
  "$ui_dir/hexu-ui" desktop-files "$ui_dir" "$ui_dir/hexu-ui" "$PREFIX/share" </dev/null >/dev/null 2>&1 || true
  printf 'Installed hexu-ui %s\n' "$ui_tag"
}

# Quote paths in commands printed for the user to run in another shell.
shell_quote() {
  quoted_path="$(printf '%s.\n' "$1" | sed "s/'/'\\\\''/g")"
  printf "'%s'" "${quoted_path%.}"
}

retry_command() {
  printf '  HEXU_PREFIX=%s %s install\n' "$(shell_quote "$PREFIX")" "$(shell_quote "$BIN_DIR/hexu")"
}

# On macOS a server build can arrive later than Linux/Windows. Prefer hexu-server-<host>,
# with graceful fallback to legacy hexud-<host> if an older release only published hexud-.
daemon_failed() {
  printf '\nThe hexu command is installed in %s. To retry the server installation:\n' "$BIN_DIR" >&2
  retry_command >&2
  exit "$1"
}

daemon_unpublished() {
  case "$(tail -n 1 "$tmp_dir/daemon-install.err")" in
    "hexu: no release found for $host" | \
    "hexu: $github_base/$SERVER_REPO/releases/latest does not exist" | \
    "see: $github_base/$SERVER_REPO/releases" | \
    "hexu: $github_base/$SERVER_REPO/releases/download/"*"/$legacy_server_asset.sha256 does not exist") return 0 ;;
  esac
  # Newer CLI versions put the platform error before a retry hint.
  case "$(sed -n '/^hexu: /p' "$tmp_dir/daemon-install.err" | tail -n 1)" in
    "hexu: "*" has no gateway build for $host") return 0 ;;
  esac
  return 1
}

installed_gateway() {
  gateway_dir="$PREFIX/opt/hexu/current"
  if [ ! -x "$gateway_dir/hexu-server" ] && [ ! -x "$gateway_dir/hexud" ] && [ ! -x "$gateway_dir/paseo" ]; then
    return 1
  fi
  gateway_tag="$(cat "$gateway_dir/.hexu-tag" 2>/dev/null || cat "$PREFIX/opt/hexu/release" 2>/dev/null)" || return 1
  case "$gateway_tag" in
    hexu-server-v[0-9]* | v[0-9]*) ;;
    *) return 1 ;;
  esac
}

# An explicit file install bypasses the CLI's published release selection.
installed_gateway_at_least() {
  installed_gateway || return 1
  [ "$gateway_tag" = "$1" ] || tag_is_newer "$gateway_tag" "$1"
}

server_asset="hexu-server-$host"
legacy_server_asset="hexud-$host"
daemon_tag=""
daemon_asset=""
if [ "$os" = Darwin ]; then
  server_latest="$(latest_tag_for "$SERVER_REPO")"
  primary_daemon_tag="$(component_release_with "$SERVER_REPO" "$server_latest" "$server_asset" "server")"
  if [ -n "$primary_daemon_tag" ] && [ "$primary_daemon_tag" = "$server_latest" ]; then
    daemon_tag="$primary_daemon_tag"
    daemon_asset="$server_asset"
  else
    legacy_daemon_tag="$(component_release_with "$SERVER_REPO" "$server_latest" "$legacy_server_asset" "server")"
    if [ -n "$primary_daemon_tag" ] && [ -n "$legacy_daemon_tag" ]; then
      if tag_is_newer "$legacy_daemon_tag" "$primary_daemon_tag"; then
        daemon_tag="$legacy_daemon_tag"
        daemon_asset="$legacy_server_asset"
      else
        daemon_tag="$primary_daemon_tag"
        daemon_asset="$server_asset"
      fi
    elif [ -n "$primary_daemon_tag" ]; then
      daemon_tag="$primary_daemon_tag"
      daemon_asset="$server_asset"
    elif [ -n "$legacy_daemon_tag" ]; then
      daemon_tag="$legacy_daemon_tag"
      daemon_asset="$legacy_server_asset"
    fi
  fi
fi
daemon_missing=""
seed_skills=""
# Linux leaves the choice of release to hexu. On macOS an empty tag means that none was found above.
if [ -z "$daemon_tag" ]; then
  if HEXU_PREFIX="$PREFIX" "$BIN_DIR/hexu" install --output text </dev/null 2>"$tmp_dir/daemon-install.err"; then
    cat "$tmp_dir/daemon-install.err" >&2
  else
    status=$?
    # Match only missing-release errors. Preserve other install failures.
    if ! daemon_unpublished; then
      cat "$tmp_dir/daemon-install.err" >&2
      daemon_failed "$status"
    fi
    seed_skills=1
    if installed_gateway; then
      printf 'Keeping installed gateway %s. No new build is available for %s.\n' "$gateway_tag" "$host"
    else
      daemon_missing=1
      printf 'Warning: hexu-server is not published for %s yet.\n' "$host" >&2
    fi
  fi
elif [ "$daemon_tag" != "$server_latest" ]; then
  if installed_gateway_at_least "$daemon_tag"; then
    printf 'Keeping installed gateway %s.\n' "$gateway_tag"
  else
    fetch "$SERVER_REPO" "$daemon_tag" "$daemon_asset" || daemon_failed 1
    HEXU_PREFIX="$PREFIX" "$BIN_DIR/hexu" install "$tmp_dir/$daemon_asset" </dev/null || daemon_failed "$?"
  fi
else
  HEXU_PREFIX="$PREFIX" "$BIN_DIR/hexu" install </dev/null || daemon_failed "$?"
fi

if [ "$host" = "linux-x64" ]; then
  install_newer_linux_ui
fi
# Seed skills separately when no gateway release was available to hexu install.
if [ -n "$seed_skills" ]; then
  HEXU_PREFIX="$PREFIX" "$BIN_DIR/hexu" skills install --all --output text </dev/null
fi

case ":${PATH:-}:" in
  *":$BIN_DIR:"*) ;;
  *)
    printf '\nAdd Hexu to your PATH:\n  export PATH=%s:"$PATH"\n' "$(shell_quote "$BIN_DIR")"
    ;;
esac

if [ "$PREFIX" != "$default_prefix" ]; then
  printf '\nSet the install location when using hexu:\n  export HEXU_PREFIX=%s\n' "$(shell_quote "$PREFIX")"
fi

if [ -n "$app_missing" ]; then
  installed="command and the daemon are"
  [ -z "$daemon_missing" ] || installed="command is"
  printf '\nThe hexu %s installed.\n' "$installed" >&2
  if [ -x "$app/Contents/MacOS/hexu-ui" ]; then
    printf 'Desktop setup did not finish. You can open the app at %s.\n' "$app" >&2
  else
    printf 'hexu.app could not be installed.\n' >&2
  fi
  exit 1
fi

# The desktop client that this computer can open now.
client=""
if [ "$os" = Darwin ]; then
  client="Open hexu.app"
elif [ -n "${DISPLAY:-}${WAYLAND_DISPLAY:-}" ] && [ -x "$BIN_DIR/hexu-ui" ]; then
  client="Run hexu-ui"
fi

printf '\nNext steps:\n'
if [ -n "$daemon_missing" ]; then
  [ -z "$client" ] || printf '  %s to connect to another computer.\n' "$client"
  printf '  Once hexu-server is published, run:\n'
  retry_command
elif [ -n "$client" ]; then
  printf '  %s. Its setup starts the daemon and finds your coding tools.\n' "$client"
else
  printf '  hexu start          start the daemon on this computer\n'
  printf '  hexu pair --relay   enable relay and show a QR code\n'
  printf '  hexu doctor         check the installation\n'
fi
