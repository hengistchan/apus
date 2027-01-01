cask "apus" do
  arch arm: "arm64", intel: "x64"

  version "0.2.4"
  sha256 arm:   "92ba3e3498dcb1a670ee537787554e720d153bc3135916b2fad884d65b973799",
         intel: "0abb0c4eb4b7d4840d0de287b220a1c49df143e597de9279ccb703351ec97e34"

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
