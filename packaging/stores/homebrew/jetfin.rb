cask "jetfin" do
  version "1.0.14"
  sha256 "6f6f32ccc0d267f97a335343f1c6101ef24a471b683f63285539de0b10430e97"

  url "https://github.com/Archerkattri/jetfin/releases/download/v#{version}/kattri-#{version}-macos-universal.dmg"
  name "Jetfin"
  desc "Native Rust desktop client for Jellyfin built with egui and libmpv"
  homepage "https://github.com/Archerkattri/jetfin"

  livecheck do
    url :url
    strategy :github_latest
  end

  app "Jetfin.app"

  zap trash: [
    "~/Library/Application Support/org.Jellyfin.Kattri",
    "~/Library/Caches/org.Jellyfin.Kattri",
    "~/Library/Preferences/org.Jellyfin.Kattri",
    "~/Library/Preferences/org.kattri.jellyfin.plist",
  ]
end
