cask "jetfin" do
  version "1.0.16"
  sha256 "480a09307434ab99a1c353f7e45d1c88a3769aa3a8910f169db526763db26763"

  url "https://github.com/Archerkattri/jetfin/releases/download/v#{version}/kattri-#{version}-macos-universal.dmg"
  name "Jetfin"
  desc "Browse and play movies, shows and music from your Jellyfin server"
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
