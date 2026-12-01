# Velva Desktop — Environment & Toolchain Status

**OS:** Debian GNU/Linux 13 (`trixie`), `x86_64`, Linux `6.12.118+deb13-amd64`

## 1. Rust Toolchain (Installed during setup)
Installed via `rustup` into `~/.cargo/bin` (ensure `export PATH="$HOME/.cargo/bin:$PATH"` or `source "$HOME/.cargo/env"` in shells):
- `rustc`: `1.100.1 (20ddd0171 2026-11-25)`
- `cargo`: `1.100.1 (3acc79c0c 2026-11-05)`
- `rustup`: `1.29.3 (edbc831ce 2026-11-02)`
- Components: `cargo`, `clippy`, `rust-docs`, `rust-std`, `rustc`, `rustfmt`

## 2. Build Tools
- `gcc`: `/usr/bin/gcc` (`14.2.0`) — **OK**
- `g++`: `/usr/bin/g++` (`14.2.0`) — **OK**
- `pkg-config`: `/usr/bin/pkg-config` (`1.8.1`) — **OK**
- `make`: `/usr/bin/make` (`4.4.1`) — **OK**
- `python3`: `/usr/bin/python3` (`3.13.5`) — **OK**
- `curl`, `wget`, `git`: **OK**
- `clang`: **MISSING**
- `cmake`: **MISSING**

## 3. System Libraries (`pkg-config`)
### Present
- `alsa`: `1.2.14` (**OK** — sufficient for `cpal` / `rodio` audio output)
- `x11`: `1.8.12` (**OK**)
- `xcb`: `1.17.0` (**OK**)
- `xkbcommon`: `1.7.0` (**OK**)
- `gl`: `1.2` (**OK** — sufficient for `eframe` / `glow` OpenGL rendering)
- `openssl`: `3.5.9` (**OK**)

### Missing
- `libpulse` (`libpulse-dev`)
- `libpipewire-0.3` (`libpipewire-0.3-dev`)
- `wayland-client` (`libwayland-dev`)
- `vulkan` (`libvulkan-dev`)
- `gtk+-3.0` (`libgtk-3-dev`)
- `sqlite3` (`libsqlite3-dev`)
- `fontconfig` (`libfontconfig1-dev`)
- `freetype2` (`libfreetype-dev`)
- `dbus-1` (`libdbus-1-dev`)

*Note:* `sudo` requires a password (`NO_NOPASSWD_SUDO`), so `apt` packages were not installed. If needed later for `rusqlite` (without `bundled`), `wgpu`/Vulkan, or native file dialogs (`rfd` GTK3), install with:
```bash
sudo apt update && sudo apt install -y cmake clang libpulse-dev libpipewire-0.3-dev libwayland-dev libvulkan-dev libgtk-3-dev libsqlite3-dev libfontconfig1-dev libfreetype-dev libdbus-1-dev
```
*(Alternatively, `rusqlite` with `features = ["bundled"]` and `eframe` with `glow` + X11 + `alsa` work with the currently installed libraries without needing `sudo`.)*

## 4. `cargo check` in `/home/df/velva-desktop-rs`
- All external crate dependencies built/checked cleanly with current system libs.
- Pre-existing scaffold compilation failed in `velva-core` (3 errors in `velva-core/src/catalog.rs` and `velva-core/src/models.rs` / `E0432`, `E0599`, `E0609` — code-level, not missing system libraries).

## 5. Brand Asset
- `/home/df/Descargas/Velva-Logotipo-Definitivo.jpg` exists (`283,206` bytes).
