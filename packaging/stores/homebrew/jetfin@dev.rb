cask "jetfin@dev" do
  version "1.0.17-dev.3"
  sha256 "cdb7c14634a1442efcfc23d315883e1404b1909fcf0374b487309b619574b3eb"

  url "https://github.com/Archerkattri/jetfin/releases/download/v#{version}/kattri-#{version}-macos-universal.dmg"
  name "Jetfin"
  desc "Browse and play movies, shows and music from your Jellyfin server"
  homepage "https://github.com/Archerkattri/jetfin"

  livecheck do
    skip "Pinned to verified development previews"
  end

  app "Jetfin.app", target: "Jetfin Dev.app"
end
