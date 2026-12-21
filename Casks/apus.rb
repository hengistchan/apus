cask "apus" do
  arch arm: "arm64", intel: "x64"

  version "0.1.3"
  sha256 arm:   "51253dbcd2c014e1330b8fdb09b5d8e7baf41e7d16cb5318cc38007ae67da30d",
         intel: "70226d5f7402464a154e99bdedcacdc50e12a35688472e28970d74681dc1864c"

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
