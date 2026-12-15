cask "captr" do
  arch arm: "arm64", intel: "x64"

  version "0.0.13"
  sha256 arm:   "63b3dce1914c3d8e0f1d93287230dae7455e71d2823705c9456510aa3c6d1dda",
         intel: "340f264e4746558c9fbbb9ae339aae86e1298bb24798ae32eb26bcb87d8cd82c"

  url "https://github.com/hengistchan/captr/releases/download/v#{version}/Captr-v#{version}-macos-#{arch}.dmg"
  name "Captr"
  desc "Ultra-fast native screenshot and screen recording app built with Rust and Native Shell (NSH)"
  homepage "https://github.com/hengistchan/captr"

  depends_on macos: :sequoia

  app "Captr.app"

  postflight do
    system_command "/usr/bin/xattr",
                   args: ["-cr", "#{appdir}/Captr.app"]
  end

  zap trash: [
    "~/Library/Application Support/Captr",
    "~/Library/Preferences/com.captr.app.plist",
  ]
end
