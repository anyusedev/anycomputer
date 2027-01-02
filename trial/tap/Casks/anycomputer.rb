cask "anycomputer" do
  version "0.0.0"
  sha256 "0000000000000000000000000000000000000000000000000000000000000000"

  url "https://github.com/anyusedev/anycomputer/releases/download/v#{version}/anycomputer-macos.app.tar.gz"
  name "anycomputer"
  desc "Lets AI agents use this computer over MCP"
  homepage "https://github.com/anyusedev/anycomputer"

  livecheck do
    url :url
    strategy :github_latest
  end

  auto_updates true
  depends_on macos: :sequoia

  app "anycomputer.app"
  binary "#{appdir}/anycomputer.app/Contents/MacOS/anycomputer"

  uninstall quit: "dev.anyuse.anycomputer"

  zap trash: [
    "~/Library/Application Support/dev.anyuse.anycomputer",
    "~/Library/Caches/dev.anyuse.anycomputer",
    "~/Library/Preferences/dev.anyuse.anycomputer.plist",
    "~/Library/Saved Application State/dev.anyuse.anycomputer.savedState",
    "~/Library/WebKit/dev.anyuse.anycomputer",
  ]
end
