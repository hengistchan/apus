cask "apus" do
  arch arm: "arm64", intel: "x64"

  version "0.2.0"
  sha256 arm:   "c35a3f333eadae0cb501e6c3dafc9debbb3e884073a0036edca6ab5f4311af09",
         intel: "50571ff4f94286f08d1dfc2b3c7d98986de173601499b2e23421d88dc14b4cb5"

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
