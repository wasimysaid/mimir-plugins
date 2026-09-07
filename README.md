# Mimir plugins

Prebuilt plugins for [Mimir](https://github.com/wasimysaid/mimir-shim).
Downloads and installation instructions only—no SDK or build toolchain required.

## Install the bridge

The bridge connects Mimir to clients such as Laplus. The same WebAssembly package
runs on Windows, macOS and Linux with a compatible Mimir host.

1. [Install or update Mimir](https://github.com/wasimysaid/mimir-shim#install-mimir).
2. Download the bridge ZIP and `SHA256SUMS` from the
   [latest release](https://github.com/wasimysaid/mimir-plugins/releases/latest).
   Check the release's required Mimir version and verify the ZIP's SHA-256 hash
   (`sha256sum`, `shasum -a 256`, or PowerShell `Get-FileHash`).
3. Extract the ZIP into a directory named `bridge`, then run:
   ```sh
   mimir plugin install ./bridge
   ```
4. Ensure `org.mimir.bridge` is enabled in Mimir. Installation preserves existing
   enablement; restart the client after updating.

### Laplus

Use a Laplus build containing the Mimir provider. In **Settings → Providers →
Add provider → Mimir**, select your installed Mimir executable, keep the command
`/org.mimir.bridge:serve`, and enable the provider. Authenticate models in Mimir,
not in Laplus launch arguments.

### Configuration skill

The Mimir installer already supplies `configure-mimir`. No skill plugin is needed.
If you installed the old `org.mimir.context` companion, disable or uninstall it
before using the installer-supplied skill to avoid duplicate guidance.

Plugin implementation and SDK source remain private. Release archives include
applicable licenses, package metadata and checksums; this repository does not
contain host binaries, credentials, test fixtures or integration screenshots.
