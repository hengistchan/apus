cask "apus" do
  arch arm: "arm64", intel: "x64"

  version "0.2.1"
  sha256 arm:   "25848327db13cb13747cfdbe8a19c2e6b2969d52e90720fc9fe592daa5e1b955",
         intel: "8042b3d5c03b22f84a3ea256fb0e35f261ebb8dee1ea4c5a7baf2a04dfa74a9d"

  url "https://github.com/hengistchan/apus/releases/download/v#{version}/Apus-v#{version}-macos-#{arch}.dmg"
  name "Apus"
  desc "Ultra-fast native screenshot and screen recording app built with Rust and Native Shell (NSH)"
  homepage "https://github.com/hengistchan/apus"

  depends_on macos: :sequoia

  app "Apus.app"

  postflight_steps do
    run "/usr/bin/xattr",
        args: ["-cr", "{{appdir}}/Apus.app"]
  end

  zap trash: [
    "~/Library/Application Support/Apus",
    "~/Library/Preferences/com.apus.app.plist",
  ]
end
