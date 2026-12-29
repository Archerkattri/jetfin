# Jetfin Nix package (Linux x86_64)

Optional distribution scaffold for the published Jetfin 1.0.15 AppImage.
`jetfin.nix` wraps the release AppImage with `appimageTools.wrapType2` and
installs the desktop entry and icon from the extracted AppImage. `default.nix`
is a convenience wrapper for `nix-build`.

## Status

The local derivation uses the same AppImage and SHA-256 digest as the AUR recipe.
Runtime GUI/playback testing under NixOS was not performed.

The package has not been added to nixpkgs; that needs a tested derivation and
nixpkgs maintainer review. It is a local expression only.

## Pinned release input

| Field | Value |
| --- | --- |
| Version | `1.0.15` |
| Asset | `kattri-1.0.15-linux-x64.AppImage` |
| URL | `https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/kattri-1.0.15-linux-x64.AppImage` |
| SHA-256 (hex) | `a5a52109697987359d0ccf262d05fdb4fa71bad641fdab3a87a8fca34d6890fb` |
| SHA-256 (SRI) | `sha256-paUhCWl5hzWdDM8mLQX9tPpxutZB/as6h6j8o01okPs=` |
| Size | 30,779,896 bytes |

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
