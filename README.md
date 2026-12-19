# Giveaway Scout

**English** · [Русский](docs/ru/README.md)

Giveaway Scout tracks game giveaways and raffles. The desktop app provides system notifications, and the CLI runs in your terminal. Both use the same core, settings, and history.

[Download for Windows](https://github.com/gogolevmatvey/giveaway-scout/releases/latest)

![Giveaway Scout main window showing sources and notification history](docs/images/giveaway-scout.png)

## Supported platforms

- Steam
- Epic Games Store
- GOG

## Giveaway sources

- SteamDB
- FreeSteamKeys
- GamerPower
- Givee Club
- Games for Farm
- Zeros
- Fanatical (Windows only)
- Epic Games Store

## Features

- Notifications for new giveaways and raffles, with links to their pages.
- Giveaway history.
- Source selection and ordering.
- Notification filters for Steam, Epic Games, and GOG.
- Command-line tools for monitoring, viewing history, changing settings, and updating the app.
- English and Russian interfaces.
- System tray support and automatic launch at Windows sign-in, with the option to start in the tray.

## Installing on Windows

Windows x64 is the primary build. Download the `*-setup.exe` installer from the [latest release](https://github.com/gogolevmatvey/giveaway-scout/releases/latest). You can install the desktop app, the CLI, or both.

## Using the CLI

If you installed the CLI, open a new PowerShell window. If the desktop app is running, quit it from the system tray menu.

```powershell
# Check the sources once
giveaway-scout-cli check

# Monitor continuously until you press Ctrl+C
giveaway-scout-cli watch
```

Run `giveaway-scout-cli --help` for the full list of commands.

## Usage statistics

The app automatically sends usage statistics to estimate the number of active users. It sends only a randomly generated installation ID and the app version.

## Development on Windows

You need Node.js 26.15.1 LTS, pnpm 12.30.1, Rust 1.100.1, Visual Studio Build Tools with C++ and the Windows SDK, and Microsoft Edge WebView2 Runtime. The Rust toolchain is pinned in `rust-toolchain.toml`. The Cargo manifests specify Rust 1.99.1 as the minimum version.

From the repository root, run these commands.

```powershell
cd src\GiveawayScout.Desktop
pnpm install --frozen-lockfile
pnpm tauri dev
```

The frontend reloads as you save changes, and Tauri rebuilds the Rust backend when its sources change. Development and release builds use separate data profiles.

## Testing and building

From `src/GiveawayScout.Desktop`, run the frontend and UI checks.

```powershell
pnpm test
pnpm build
pnpm test:ui:browser
pnpm test:ui:native
```

Native UI and installer tests require .NET SDK 10.0.405 LTS. Native UI tests use a separate profile and controlled test data. Windows notifications, launch at sign-in, and update installation are verified separately.

From the same directory, run the checks for the Rust core and release tools.

```powershell
cd src-tauri
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
```

To create an internal Windows x64 build, run this command from the repository root.

```powershell
.\scripts\build-windows.ps1 -BuildLabel next
```

The desktop and CLI executables are written to `src/GiveawayScout.Desktop/src-tauri/target-windows-x64-next/release/`. The `*-setup.exe` installer is in its `bundle/nsis/` subdirectory. The update channel is disabled in standard internal builds.

To build the CLI on its own with Cargo, run these commands from the repository root.

```powershell
cd src\GiveawayScout.Desktop\src-tauri
cargo build -p giveaway-scout-cli --release --locked
```

## License

[MIT](LICENSE).
