# Homebrew tap for anycomputer

[anycomputer](https://github.com/anyusedev/anycomputer) lets AI agents use your
computer over MCP.

On macOS 15 or later:

```bash
brew install --cask anyusedev/tap/anycomputer
```

That also gives you the `anycomputer` command, which is inside the app. The app
updates itself. `brew upgrade` also updates it, if it hasn't done so yet.

## How it is updated

Every hour, the [`update` workflow](.github/workflows/update.yml) looks for a new
release. It checks that both of anycomputer's update keys signed the app, puts its
checksum into the cask, installs it on a Mac, and only then pushes. To not wait
for the next hour, run it by hand.

If anycomputer's update keys change, `scripts/update-keys.pub` has to change with
them.
