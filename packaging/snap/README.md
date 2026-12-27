# Jetfin Snapcraft scaffold (Linux x86_64)

Optional distribution scaffold that packages the published Jetfin 1.0.14
Linux x64 AppImage for Snapcraft. GitHub Actions run `52050835039` built the
snap on Ubuntu and inspected its packaged files; Snap install/launch under
strict confinement remains unvalidated locally.

## Status

| Item | State |
| --- | --- |
| YAML file | Written; parses as YAML (`python3` + PyYAML static check) |
| `snapcraft pack` | **Passed** in GitHub Actions run `52050835039` (`snap` job) |
| Snap install / launch / strict confinement | **Not validated** - no snapd/snap run |
| AppImage extraction in `override-build` | **Built** in GitHub Actions; launcher runtime unvalidated |
| Launcher shell syntax | Checked with `sh -n`/`bash -n` and disposable launcher test |

No Snap Store account, login, or publication step was performed. A Snap Store
submission needs the owner's account, a tested build, and review of store
metadata/screenshots.

## What `snapcraft.yaml` does

- `base: core22`, `confinement: strict`, `architectures: [amd64]`.
- Downloads the pinned `v1.0.14` AppImage from GitHub Releases with
  `source-checksum: sha256/990f1885e8292e84f6e29850968a0482877c4434753f931d53cf72aeeedf4ddb`
  (same digest as `packaging/stores/aur/PKGBUILD` and the release asset).
- Extracts the AppImage at build time with `--appimage-extract` into
  `opt/jetfin`. It does not mount the AppImage at runtime because strict snaps
  cannot use `/dev/fuse`.
- Ships a launcher at `bin/jetfin` (`launcher/jetfin`) that runs the extracted
  `usr/bin/kattri` with `opt/jetfin/usr/lib` on `LD_LIBRARY_PATH`, matching the
  AppImage's own `AppRun`, and points `HOME` at `SNAP_USER_DATA` so settings and
  downloads stay writable inside the snap's data area.
- Installs `snap/gui/jetfin.desktop` and `snap/gui/kattri.svg` (the SVG is a copy
  of `packaging/linux/icons/kattri.svg`) for desktop integration.

## Plugs

Defined on `apps.jetfin`: `desktop`, `desktop-legacy`, `wayland`, `x11`,
`opengl`, `audio-playback`, `network`, `network-bind`, `home`, `joystick`, and
`password-manager-service`.

`password-manager-service` is needed for the Linux Secret Service credential
store in `crates/kattri-platform` and is **not** auto-connected under strict
confinement. After installation the owner/user must connect it manually
(unvalidated):

```sh
sudo snap connect jetfin:password-manager-service
```

`network-bind` is needed because playback uses the loopback relay. The
`joystick` plug covers gamepad input; physical controller behavior in the snap
is unvalidated.

## Build and test

The manual **Check Jetfin Snap and Nix packages** workflow builds the snap,
checks its packaged files, and retains it as an Actions artifact for seven days.
It does not publish to the Snap Store. For a local build on Ubuntu with
Snapcraft and its build provider configured, run from the repository root:

```sh
cd packaging/snap
snapcraft pack
sudo snap install --dangerous ./jetfin_1.0.14_amd64.snap
snap connections jetfin
jetfin
```

Only install a local build you trust. The GNOME extension supplies the desktop
runtime and graphics integration for core22. The package uses strict confinement
and the development grade pending runtime testing.

Before publication, verify launch under Wayland and X11, sign-in and restart
with a disposable account, playback through the loopback relay, downloads,
and controller input. Check Secret Service behavior with the password manager
plug disconnected before deciding whether to grant that access.
