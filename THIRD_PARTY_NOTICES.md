# Third-party software

Trace's installer ships these programs **unmodified, as separate executables**
in its `tools` folder. Trace runs them as child processes; it does not link
to them. Their licences apply to those files only.

| Program | Use in Trace | Licence | Source code |
|---|---|---|---|
| adb (Android SDK Platform-Tools) | Android extraction | Apache 2.0 | https://android.googlesource.com/platform/packages/modules/adb |
| libimobiledevice, libplist, libusbmuxd, libimobiledevice-glue (idevice_id, ideviceinfo, idevicepair, idevicebackup2) | iPhone pairing and backups | LGPL-2.1 (libraries), GPL-2.0 (tools) | https://libimobiledevice.org — Windows builds from MSYS2: https://packages.msys2.org/base/mingw-w64-libimobiledevice |
| OpenSSL and other MSYS2 runtime DLLs used by the above | dependencies | Apache 2.0 / various | https://packages.msys2.org |
| smartctl (smartmontools) | S.M.A.R.T. data | GPL-2.0 | https://www.smartmontools.org |

Under the GPL and LGPL you may obtain the complete corresponding source code
for these programs from the links above, for the exact versions shipped (see
the version output of each tool, e.g. `smartctl --version`). If a link stops
working, open an issue on Trace's repository and the source will be provided.

The offline base map uses **Natural Earth** data (public domain),
https://www.naturalearthdata.com.

Fonts: **Inter** (SIL Open Font License 1.1) and **JetBrains Mono** (SIL
Open Font License 1.1), bundled via Fontsource.

Rust crates and npm packages used to build Trace are listed in `Cargo.lock`
and `app/package-lock.json` with their licences (all permissive: MIT,
Apache-2.0, BSD, ISC, Zlib, MPL-2.0 for some build-time-only packages).
