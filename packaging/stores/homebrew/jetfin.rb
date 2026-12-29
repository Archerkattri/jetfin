cask "jetfin" do
  version "1.0.15"
  sha256 "dd3f41de304e63561da8f88bb4f9ed01bbadd22ae435eaddb3c65889a340f9b5"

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
