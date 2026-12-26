cask "apus" do
  arch arm: "arm64", intel: "x64"

  version "0.2.2"
  sha256 arm:   "5d0d5597e667cc1ca019fa185506d2d396561c21af8455043283dc3a0a8da8f6",
         intel: "43a4b5bd67190af08a19024edcceb67e51a8d16c6b8fb2204a30cc88f626e6e8"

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
