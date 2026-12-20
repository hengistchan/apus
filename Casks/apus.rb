cask "apus" do
  arch arm: "arm64", intel: "x64"

  version "0.1.0"
  sha256 arm:   "757a57e45f8c5e3483a3dfdd3b07d22ec590fed42881d241a6dadd7105292984",
         intel: "37ac16087e6cf6d17a3821374042dfbbf9e456482cc82bf8e631852bbbf2a3c3"

  url "https://github.com/hengistchan/apus/releases/download/v#{version}/Apus-v#{version}-macos-#{arch}.dmg"
  name "Apus"
  desc "Ultra-fast native screenshot and screen recording app built with Rust and Native Shell (NSH)"
  homepage "https://github.com/hengistchan/apus"

  depends_on macos: :sequoia

  app "Apus.app"

  postflight do
    system_command "/usr/bin/xattr",
                   args: ["-cr", "#{appdir}/Apus.app"]
  end

  zap trash: [
    "~/Library/Application Support/Apus",
    "~/Library/Preferences/com.apus.app.plist",
  ]
end
