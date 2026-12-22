cask "apus" do
  arch arm: "arm64", intel: "x64"

  version "0.1.4"
  sha256 arm:   "63ec1ae2ecab5769028a0aeb57b7f0c39e430a5a35ea386c6f4fa5899e82031b",
         intel: "5eb88e0283231d848f2746ac0dc28efd3f92c6d4789e75f38fc4268f3919c5d5"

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
