<p align="center">
  <img src="assets/banner.svg" alt="Tinydroid: an entire Android emulator in 50 MB of RAM" width="100%">
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-free%20for%20personal%20use-2747FF" alt="License: free for personal use"></a>
  <img src="https://img.shields.io/badge/runs%20on-Windows%20%C2%B7%20Linux%20%C2%B7%20browser-2747FF" alt="Runs on Windows, Linux and in the browser">
  <img src="https://img.shields.io/badge/Android-11%20(API%2030)-2747FF" alt="Android 11, API 30">
</p>

> [!WARNING]
> Tinydroid is not affiliated with any token, coin or crypto community. If anyone uses the name Tinydroid for one, it is not us. That includes the token on Solana.

**The same app on the same Android™ 11: 2,962 MB of RAM in Android Studio's emulator, 6 MB in Tinydroid.**

Tinydroid runs Android apps without running a phone. There is no emulated computer, no kernel to boot and nothing to switch on in the BIOS. Start it, drag an APK into the window, and use the app.

So it is not an emulator. It is a compatibility layer, like [Wine](https://www.winehq.org), but for Android apps.

| [Markor](https://f-droid.org/packages/net.gsantner.markor/) open on Android 11 | Android Studio's emulator | Tinydroid |
|---|---|---|
| Memory | 2,962 MB | 6 MB |
| On the disk | 3.2 GB | 120 MB |
| Virtualization | needed to be fast | not needed |

An app that somebody is using takes more than one that waits: 25 MB on average over 84 open-source apps, Android included. [How this was measured](docs/usage.md#measurements)

It is experimental. Most of the open-source apps we tried work, some do not: see [what works](#what-works).

> **Fork notice (`jakubix30/tinydroid`):** This fork removes the default one-device-per-computer restriction (multiple instances run side by side by default; pass `--single` to restore the original lock), adds a shared Windows system tray mode (`--tray`), a built-in native MCP HTTP/JSON-RPC server (`--mcp [PORT]`), a standalone `adb` MCP stdio wrapper (`tools/mcp-adb/`), a macro bot (`tools/mcp-native/macro.mjs`), and a multi-instance live-preview Manager (`tools/manager/`). See [Multiple instances, tray & MCP](#multiple-instances-tray-and-mcp) below.

## Get it

Tinydroid is free for personal use. Business use needs a [paid license](#license).

**Windows** (64-bit, Windows 10 1803 or newer): download the ZIP from [Releases](https://github.com/zhinea/tinydroid/releases), unpack it, run `tinydroid-v<version>.exe` and drag an APK into the window. The program is not signed, so Windows may warn that the publisher is unknown, and Windows Defender may flag the download. [Why, and how to check](docs/usage.md#a-virus-warning).

**Linux** (x86-64): unpack the `.tar.xz` from the same place or [build it](docs/building.md), then

    ./tinydroid --serve 8080 --net

and open http://localhost:8080.

**Browser**: the same runtime as WebAssembly, slower, without a JIT. See [building.md](docs/building.md).

Once a day the packages report how well Tinydroid ran, which apps crashed, and what kind of computer it runs on. The home screen says so before anything is sent. [What is sent, and how to turn it off](docs/privacy.md)

## For app developers

    adb connect localhost:5555
    adb install app-debug.apk
    adb logcat

Android Studio, Gradle, Flutter and React Native find the device like any other. On Linux, start it with `--adb` for that. `logcat`, `am instrument`, `run-as`, `forward` and `reverse` work, and your app reaches the computer as `10.0.2.2`, as in the official emulator. Only a debugger (JDWP) is missing so far. [More about adb](docs/usage.md#developing-with-adb)

## How it fits into 50 MB

Emulators run a whole phone: a kernel, its drivers, some hundred processes. Tinydroid leaves the phone away and keeps what apps see of it.

- **One process.** The framework of AOSP 11 runs on an own virtual machine for DEX code with a JIT, next to the app.
- **ARM64 libraries** are translated to x86-64 while they run. There is no guest kernel: their system calls are answered by Tinydroid.
- **System services**, windows, text, OpenGL ES and video decoders are written anew in Rust and Java, and take memory only when an app uses them.
- **Memory that nobody touches** is packed after a moment and unpacked when it is needed again.

The details are in [an architecture document](docs/architecture.md).

## Multiple instances, tray and MCP

This fork runs **multiple Tinydroid instances by default**. Pass `--single` to restore the original one-device-per-computer lock.

When running multiple instances simultaneously, give each instance its own data folder and ports:

    tinydroid.exe --data D:\td\inst1 --adb 5555 --mcp 8088 --tray
    tinydroid.exe --data D:\td\inst2 --adb 5557 --mcp 8089 --tray

### Shared system tray (`--tray`, Windows)
- Starts hidden and keeps running fully in the background (MCP, ADB, macros, WebView), trimming unused working-set RAM automatically when hidden.
- Only **one** shared tray icon is created across all `--tray` instances (no duplicates).
- Right-clicking the tray icon opens a submenu for **each** running instance (`Show`/`Hide`, `Bring to Front`, `Hide to Tray`, `Quit Instance`), plus **Show All**, **Hide All**, and **Quit All**.
- Clicking `X` on a `--tray` window hides it back to the tray.

### Multi-instance Manager (`tinydroid-manager.exe` / `tools/manager/`)
- **Native lightweight Rust app (`tinydroid-manager.exe`, zero dependencies)** ships right next to `tinydroid-v<version>.exe` in the Windows ZIP, auto-detects it in the same folder, opens a clean app window AND serves the dashboard at `http://127.0.0.1:18080` (`--headless` for web-only).
- Higher default port ranges: Manager `:18080`, MCP `:18100+`, ADB `:15555+` (still auto-discovers legacy `:8088–8099`).
- Auto-refreshes live PNG previews with a single **Pokaż / Ukryj** toggle button and **Stop**.
- Node.js fallback is still available at `tools/manager/server.mjs`.

### MCP integrations & macro bot

1. **Native MCP (built into `tinydroid`, `--mcp [PORT]`, default `8088`)**
   - HTTP/JSON-RPC 2.0 endpoint on `http://127.0.0.1:<port>/mcp` (health check at `/health`).
   - Direct framebuffer `screenshot` (waits automatically for the next frame), `tap`, `touch`, `swipe`, `key`, `press_key`, `home`, `back`, `text`, `scroll`, `rotate`, `set_fps`, `set_game_mode`, `open_apk` (auto-copies host APKs into `<data>/data/app/`), `show_window`, `hide_window`, `toggle_window`, `quit`, `get_screen_info`.
   - Works on **both debuggable and release apps** (same input path as the window/`--serve`).
   - Optional stdio bridge for stdio-only MCP clients: `node tools/mcp-native/bridge.mjs http://127.0.0.1:8088/mcp`.
   - Macro bot runner: `node tools/mcp-native/macro.mjs --file tools/mcp-native/example.macro` (supports `--loop N` and inline commands).
2. **ADB MCP wrapper (`tools/mcp-adb/server.mjs`)**
   - Zero-dependency Node.js stdio MCP server that manages multiple Tinydroid instances (`start_instance`, `stop_instance`, `list_instances`) and wraps `adb` (`install`, `uninstall`, `shell`, `am_start`, `pm_list`, `logcat`, `screencap`, `push`, `pull`, `input`, `uiautomator_dump`).
   - On Tinydroid, `adb input` and `uiautomator dump` remain limited to `android:debuggable` apps; use the native MCP server when you need full UI interaction on release apps.

## Upstream notes (root & services)

- It has no replacement for Google's services, no root (`ro.debuggable=0`, `ro.secure=1`), and says honestly that it is Tinydroid. Apps that insist on a certified phone will not run. For optional lightweight GMS package stubs (`--fake-gms`) and analysis of microG alternatives, see [docs/gms.md](docs/gms.md).
- For network inspection, `--proxy URL` is built in, and host-side app data lives directly inside the `--data` folder.

## What works

Apps made with Android's own views, Jetpack Compose, Flutter, React Native, web pages inside, or C and C++. OpenGL ES 3, video in H.264 and H.265, sound, files, the clipboard, split APKs, and the network.

368 free apps from F-Droid were tried with it: 169 do what they are for, 179 start but mostly want an account, a server or a second device before they show more, and 20 do not work. [The list](docs/apps.md)

Not there: camera, Bluetooth, Google Play and everything that needs it, 32-bit libraries. Heavy 3D games stutter without a graphics card. Web pages inside apps need Chrome or Chromium on the computer. [All limitations](docs/usage.md#limitations)

## Contributing

An app that does not work is the most useful report there is: its name, where to get it, and the log. [CONTRIBUTING.md](CONTRIBUTING.md) says how to build, test and send a change. Tinydroid speaks English, Indonesian and Simplified Chinese so far, and [another language is one text file](CONTRIBUTING.md#translating). [Documentation](docs/)

## Support

If you want to support the development of Tinydroid, you can do that through [GitHub Sponsors](https://github.com/sponsors/zhinea).

A report about an app that fails, or a repair, helps just as much.

## License

Tinydroid is free for personal and other noncommercial use, under the [PolyForm Noncommercial License 1.0.0](LICENSE).

**Business use needs a paid license.** Write to [fadla@biome.id](mailto:fadla@biome.id).

Android's system files and some libraries belong to others and have their own licenses, listed in [NOTICE](NOTICE).

Android is a trademark of Google LLC. Tinydroid is an independent project and has no connection with Google.
