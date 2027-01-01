cask "jetfin@dev" do
  version "1.0.17-dev.1"
  sha256 "82f74fef2130429e5119c2fa48d72246617772cb479a3f8765a5dd202391aeb1"

  url "https://github.com/Archerkattri/jetfin/releases/download/v#{version}/kattri-#{version}-macos-universal.dmg"
  name "Jetfin"
  desc "Browse and play movies, shows and music from your Jellyfin server"
  homepage "https://github.com/Archerkattri/jetfin"

  livecheck do
    skip "Pinned to verified development previews"
  end

  app "Jetfin.app", target: "Jetfin Dev.app"
end
