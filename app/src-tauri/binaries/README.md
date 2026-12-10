Helper programs bundled with the app land here (they are not committed):

* `adb.exe` + `AdbWinApi.dll`, `AdbWinUsbApi.dll` – Android SDK Platform-Tools (Apache 2.0)
* `idevice_id.exe`, `ideviceinfo.exe`, `idevicepair.exe`, `idevicebackup2.exe` and DLLs – libimobiledevice (LGPL-2.1 / GPL-2.0)
* `smartctl.exe` – smartmontools (GPL-2.0)

Run `scripts/fetch-tools.ps1` (Windows) to download them from their official sources.
They are shipped unmodified as separate programs; see THIRD_PARTY_NOTICES.md.
