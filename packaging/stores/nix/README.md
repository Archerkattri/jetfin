# Jetfin Nix package (Linux x86_64)

Optional distribution scaffold for the published Jetfin 1.0.14 AppImage.
`jetfin.nix` wraps the release AppImage with `appimageTools.wrapType2` and
installs the desktop entry and icon from the extracted AppImage. `default.nix`
is a convenience wrapper for `nix-build`.

## Status

**Built in GitHub Actions run `52050835039`** (`nix` job): `nix-build
--no-out-link packaging/stores/nix` succeeded and the executable, icon, and
desktop-entry assertions passed on Ubuntu. The pinned URL and SRI hash match
the `v1.0.14` release asset and `packaging/stores/aur/PKGBUILD`
(`sha256 990f1885e8292e84f6e29850968a0482877c4434753f931d53cf72aeeedf4ddb`,
size 30,685,688 bytes), and `appimageTools.wrapType2` is used as required.
Runtime GUI/playback testing under NixOS was not performed.

The package has not been added to nixpkgs; that needs a tested derivation and
nixpkgs maintainer review. It is a local expression only.

## Pinned release input

| Field | Value |
| --- | --- |
| Version | `1.0.14` |
| Asset | `kattri-1.0.14-linux-x64.AppImage` |
| URL | `https://github.com/Archerkattri/jetfin/releases/download/v1.0.14/kattri-1.0.14-linux-x64.AppImage` |
| SHA-256 (hex) | `990f1885e8292e84f6e29850968a0482877c4434753f931d53cf72aeeedf4ddb` |
| SHA-256 (SRI) | `sha256-mQ8YhegpLoT24phQlooEgod8RDR1P5MdU89yru7fTds=` |
| Size | 30,685,688 bytes |

## Usage (unvalidated)

From the repository root with nixpkgs available:

```sh
nix-build packaging/stores/nix
./result/bin/jetfin
```

Or as an overlay / `callPackage`:

```nix
final: prev: {
  jetfin = prev.callPackage ./packaging/stores/nix/jetfin.nix { };
}
```

## Build verification

The manual **Check Jetfin Snap and Nix packages** workflow pins nixpkgs,
builds the x86_64-linux derivation and checks the executable, icon and desktop
entry. The derivation checks for the Jetfin binary, libmpv and libjpeg inside
the extracted AppImage and fails if the upstream desktop fields change.

The workflow neither launches the GUI nor submits anything to nixpkgs. Before
distribution, test display and GPU access, audio, credential storage and playback
inside the FHS environment on NixOS with a disposable profile.
