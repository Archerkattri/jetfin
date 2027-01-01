cask "jetfin@dev" do
  version "1.0.17-dev.2"
  sha256 "0b01d877bcf55c4f37321bec36f460223500ad0ffd9f530c40dcf5d61b21f305"

  url "https://github.com/Archerkattri/jetfin/releases/download/v#{version}/kattri-#{version}-macos-universal.dmg"
  name "Jetfin"
  desc "Browse and play movies, shows and music from your Jellyfin server"
  homepage "https://github.com/Archerkattri/jetfin"

  livecheck do
    skip "Pinned to verified development previews"
  end

  app "Jetfin.app", target: "Jetfin Dev.app"
end
