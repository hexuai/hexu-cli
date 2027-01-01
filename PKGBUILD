# Maintainer: hexu contributors
pkgbase=hexu
pkgname=('hexu' 'hexu-ui')
pkgver=0.23.0
pkgrel=7
arch=('x86_64' 'aarch64')
url='https://github.com/hexuai/hexu'
license=('Apache-2.0' 'MIT' 'OFL-1.1')
makedepends=('git' 'nodejs>=24' 'npm' 'rust' 'cargo' 'pkgconf' 'clang' 'python' 'zig>=0.17' 'cmake' 'zstd')
options=('!strip' '!debug' '!lto')

_root="${startdir}"

build() {
  cd "${_root}"
  make dist

  export CARGO_TARGET_DIR="${srcdir}/hexu-ui-target"
  make -C "${_root}" hexu-ui HEXU_UI_TARGET="${CARGO_TARGET_DIR}"
}

check() {
  export CARGO_TARGET_DIR="${srcdir}/hexu-ui-target"
  make -C "${_root}" hexu-ui-check HEXU_UI_TARGET="${CARGO_TARGET_DIR}"
}

package_hexu() {
  pkgdesc='Native Porffor-compiled hexu-server CLI, daemon supervisor, and worker'
  depends=('git')
  conflicts=('turbopaseo')
  replaces=('turbopaseo')
  optdepends=(
    'hexu-ui: native fastframe/egui desktop UI (alternative UI)'
    'openssh: SSH connections and Git remotes'
  )

  local _arch_name="linux-x64"
  if [[ "$CARCH" == "aarch64" ]]; then
    _arch_name="linux-arm64"
  fi

  install -dm755 "${pkgdir}/usr/lib" "${pkgdir}/usr/bin"
  "${_root}/dist/hexu-server-${_arch_name}" --unpack="${pkgdir}/usr/lib/hexu"
  ln -s ../lib/hexu/hexu-server "${pkgdir}/usr/bin/hexu-server"
  ln -s hexu-server "${pkgdir}/usr/bin/paseo"
  install -Dm755 "${_root}/dist/hexu-${_arch_name}" "${pkgdir}/usr/bin/hexu"
}

package_hexu-ui() {
  pkgdesc='hexu native desktop UI for coding agents (fastframe + egui)'
  depends=('glibc' 'gcc-libs' 'libglvnd' 'wayland' 'libxkbcommon' 'libxcb' 'fontconfig' 'desktop-file-utils')
  optdepends=('hexu: native local daemon')
  conflicts=('tpui')
  replaces=('tpui')

  local _bin="${_root}/builds/hexu-ui/hexu-ui"
  install -Dm755 "${_bin}" "${pkgdir}/usr/bin/hexu-ui"
  install -Dm644 "${_root}/builds/hexu-ui/hexu-ui-licenses.txt" -t "${pkgdir}/usr/share/licenses/hexu-ui"
  install -Dm644 "${_root}/native/hexu-ui/assets/hexu.desktop" \
    "${pkgdir}/usr/share/applications/hexu.desktop"
  for _sz in 16x16 32x32 48x48 64x64 128x128 256x256 512x512; do
    install -Dm644 "${_root}/native/hexu-ui/assets/icons/${_sz}/hexu.png" \
      "${pkgdir}/usr/share/icons/hicolor/${_sz}/apps/hexu.png"
  done
}
