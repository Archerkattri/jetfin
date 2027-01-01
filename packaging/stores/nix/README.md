# Jetfin Nix package (Linux x86_64)

Optional distribution scaffold for the published Jetfin 1.0.16 AppImage.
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
| Version | `1.0.16` |
| Asset | `kattri-1.0.16-linux-x64.AppImage` |
| URL | `https://github.com/Archerkattri/jetfin/releases/download/v1.0.16/kattri-1.0.16-linux-x64.AppImage` |
| SHA-256 (hex) | `d248f3d85487a7baca855b93fa9a2361a40b71773d4ea50a016a69c4fc61ee61` |
| SHA-256 (SRI) | `sha256-0kjz2FSHp7rKhVuT+pojYaQLcXc9TqUKAWppxPxh7mE=` |
| Size | 31,930,872 bytes |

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
