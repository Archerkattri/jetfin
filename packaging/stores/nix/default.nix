{ pkgs ? import <nixpkgs> { } }:
pkgs.callPackage ./jetfin.nix { }
