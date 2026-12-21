cask "apus" do
  arch arm: "arm64", intel: "x64"

  version "0.1.2"
  sha256 arm:   "1de4162f62568e6983075eb7b760c8be55b643b3536ff705ef7073e0bf1ada60",
         intel: "a6b6f7530d444f06d40d4c52b8ed33e26676b39e2584a4cc2a5e81e87fd0401f"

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
