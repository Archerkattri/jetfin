{ lib
, fetchurl
, appimageTools
}:

appimageTools.wrapType2 (finalAttrs: {
  pname = "jetfin";
  version = "1.0.15";

  src = let version = finalAttrs.version; in fetchurl {
    url = "https://github.com/Archerkattri/jetfin/releases/download/v${version}/kattri-${version}-linux-x64.AppImage";
    hash = "sha256-paUhCWl5hzWdDM8mLQX9tPpxutZB/as6h6j8o01okPs=";
  };

  extraInstallCommands = ''
    root=${finalAttrs.contents}
    test -x "$root/usr/bin/kattri"
    test -s "$root/usr/lib/libmpv.so.2"
    test -s "$root/usr/lib/libjpeg.so.8"
    install -Dm644 "$root/usr/share/icons/hicolor/scalable/apps/kattri.svg" \
      "$out/share/icons/hicolor/scalable/apps/jetfin.svg"
    desktop="$out/share/applications/jetfin.desktop"
    install -Dm644 "$root/usr/share/applications/kattri.desktop" "$desktop"
    substituteInPlace "$desktop" \
      --replace-fail 'Exec=kattri %u' 'Exec=jetfin %u' \
      --replace-fail 'Icon=kattri' 'Icon=jetfin'
  '';

  meta = {
    description = "Browse and play movies, shows and music from your Jellyfin server";
    homepage = "https://github.com/Archerkattri/jetfin";
    license = lib.licenses.gpl3Only;
    sourceProvenance = with lib.sourceTypes; [ binaryNativeCode ];
    platforms = [ "x86_64-linux" ];
    mainProgram = "jetfin";
  };
})
