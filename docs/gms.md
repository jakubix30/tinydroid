# Google Play Services / microG in Tinydroid

Tinydroid does **not** include Google Play Services (`com.google.android.gms`) or Play Store (`com.android.vending`). Because Tinydroid runs a single Android app process at a time (no full multi-process Binder daemon ecosystem), installing a standard `GmsCore.apk` (microG) or Google Play Services APK does **not** work out of the box.

This document records the three realistic approaches considered for this fork.

---

## Approach A — Lightweight opt-in PackageManager stubs (**implemented**, `--fake-gms`)

Enable explicitly when launching an instance:

```powershell
tinydroid.exe --data D:\td\inst1 --mcp 18100 --fake-gms
```

What it does (in `java/tinydroid/Pm.java`, gated by `debug.tinydroid.fake_gms=1`):
- `getApplicationInfo`, `getPackageInfo`, and `getPackageUid` return minimal valid stub records for:
  - `com.google.android.gms` (`versionCode: 240000000`, `versionName: "24.00.00 (fake)"`)
  - `com.android.vending` (`versionCode: 84000000`, `versionName: "40.0.0 (fake)"`)
- **Off by default**, so apps that degrade cleanly when GMS is absent keep their normal fallback behavior.

What works:
- Apps that only check whether `com.google.android.gms` / `com.android.vending` is installed at startup.

What does **not** work:
- Actual Google Sign-In tokens, Firebase Cloud Messaging (FCM) push notifications, Google Maps SDK rendering, Play Billing, Play Integrity / SafetyNet, or Widevine DRM.
- If an app crashes or hangs after detecting the fake stub, disable `--fake-gms` and check `storage\tinydroid.log` to see which GMS service/class it tried to bind.

---

## Approach B — Selective embedded microG-style APIs (not implemented, high effort)

Instead of running `GmsCore.apk` in a separate process (which Tinydroid does not support), selected APIs would be implemented directly inside `java/tinydroid/`:
- **Signature spoofing** (`FAKE_PACKAGE_SIGNATURE` in `java/tinydroid/Pm.java`).
- **OAuth / Google Sign-In** bridged through Tinydroid's existing WebView / host-browser callback mechanism.
- **Mock Location / FusedLocationProvider** returning static or configurable coordinates.
- **No-op / safe Binder stubs** for common GMS service intents (`com.google.android.gms.common.service.START`, analytics, crash reporting).

Still impossible without hardware/Google attestation:
- **Play Integrity / SafetyNet** (banking apps, strict anti-cheat).
- **Background FCM push** when the app is closed (single-app runtime model).
- **Widevine DRM**.

---

## Approach C — Full Android with microG / GApps (recommended for full GMS)

If an app truly depends on working Google Play Services, FCM push, Play Store, or full microG:
- Run **Redroid** (Docker on Linux), **Waydroid**, or the **official Android Studio Emulator** with GApps or microG installed.
- Trade-off: ~1–2 GB RAM per instance instead of Tinydroid's ~10–30 MB RAM.
