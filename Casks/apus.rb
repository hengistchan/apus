cask "apus" do
  arch arm: "arm64", intel: "x64"

  version "0.1.1"
  sha256 arm:   "e4a9a0dbbcf036eb96ea4b3afaa0bbef433d095d5c5d5814a7bd7fba7a2b7dd8",
         intel: "f80ecaeb71d7f598658871fd3d6f5176b9c1d13ebbd8e82f40c279c38daf9698"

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
