cask "apus" do
  arch arm: "arm64", intel: "x64"

  version "0.2.3"
  sha256 arm:   "144b6dcd000913d5fb2650cb883308657e7fcf3ff93f236c033eef0e9e7bb9e0",
         intel: "6283d870b43229363d1960ca7d7bb58fc289f68520fdca1c70eba8a47fbddc1d"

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
