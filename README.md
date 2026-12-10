# Trace

Forensic recovery for Windows: deleted files from hard drives, SSDs, USB sticks and memory cards, and deleted messages, calls and app data from Android phones and iPhone backups. Everything is read-only, hashed and logged in a tamper-evident case file.

## What it does

| Source | What Trace recovers |
|---|---|
| **Hard drives, USB sticks, SD cards** (NTFS, FAT12/16/32, exFAT) | Deleted files **with their original names, folders and dates**, read from the file system's own records. Deleted folders are walked too. Each file is checked for whether its data has since been overwritten. |
| **Any drive, card or image** (formatted, damaged, unknown file system) | **Deep scan**: finds 30+ formats by their internal structure and works out each file's exact length (JPEG, PNG, GIF, BMP, HEIC/AVIF, TIFF + camera RAW, MP4, MOV, 3GP, M4A, AVI, WAV, WebP, MP3, PDF, DOCX/XLSX/PPTX, ODF, EPUB, DOC/XLS/PPT/MSG, ZIP, APK, JAR, 7z, SQLite). Can be limited to free space. |
| **Android** (unlocked, USB debugging on) | Logical extraction of shared storage, photos and the phone's trash. With **root**: every app's private databases, or a raw image of the data partition. |
| **iPhone** (unlocked, trusted) | Full local backup over USB, **including encrypted backups** when the backup password is given. Existing iTunes/Finder/Apple Devices backups can be opened too. |
| **Inside phone databases** | **Deleted rows** rebuilt from SQLite freeblocks, unallocated space, freelist pages, write-ahead logs (WAL) and rollback journals, plus earlier versions of edited rows. |
| **App parsers** | SMS/MMS, iMessage, call history (incl. FaceTime and WhatsApp calls on iPhone), contacts, WhatsApp (Android and iPhone, incl. shared locations), Chrome and Safari history, iPhone Photos (incl. Recently Deleted), Notes, Android trash and thumbnail caches, photo GPS from EXIF. Every other app database gets a generic deleted-row pass. |
| **Drive health** | S.M.A.R.T. for SATA, NVMe and most USB drives: health score, spin-ups, power-on hours, reallocated/pending sectors, SSD wear, temperature history and a read-only surface scan heat map. |
| **Cases and reports** | Hash-chained audit log, SHA-256 + MD5 for every extracted file, integrity check, timeline, map of recovered locations, HTML report that prints to PDF. |

### What it can't do (and why)

* **Locked phones:** Trace does not bypass passcodes or device encryption. The phone must be unlocked and the user must allow the connection.
* **Deleted files from a modern phone's internal storage:** iOS and Android encrypt each file with its own key and destroy that key when the file is deleted, so no software can bring the file back. What survives (database rows, thumbnails, trash, backups, cloud copies) is what Trace recovers.
* **SSDs:** Windows sends TRIM after deletions, and the drive usually erases those blocks soon after, so recovery is often limited.
* **Data that has been overwritten.**

## Using it

Install the Windows build (`Trace_x.y.z_x64-setup.exe` or `.msi`). The app asks for administrator rights because Windows only lets administrators read raw drives and S.M.A.R.T. data.

* **iPhones** need Apple's USB driver, which comes with the free **Apple Devices** app (or iTunes) from Microsoft Store.
* **Android** phones need USB debugging turned on (Settings → About phone → tap Build number 7 times → Developer options → USB debugging). Some phones also need the maker's USB driver.

Cases are stored in `Documents\Trace\<case id>`:

```
case.json      case details
audit.log      hash-chained log of every action (any edit breaks verification)
items.jsonl    every evidence item found
evidence/      recovered and extracted files
sources/       disk images and phone extractions
```

### Command line

The `trace` CLI runs the same engines (handy for scripting and huge jobs):

```
trace drives
trace partitions \\.\PhysicalDrive2
trace image \\.\PhysicalDrive2 --case D:\cases\C-0001
trace recover D:\cases\C-0001\sources\PhysicalDrive2.img --case D:\cases\C-0001
trace carve E:\card.img --case D:\cases\C-0002 --types jpg,isobmff
trace android devices
trace android extract 1A2B3C4D --method filesystem --case D:\cases\C-0003
trace ios backups
trace ios import "C:\Users\me\Apple\MobileSync\Backup\00008110-…" --case D:\cases\C-0004 --password ********
trace sqlite msgstore.db --deleted
trace health
trace surface \\.\PhysicalDrive1 --quick 4096
trace case verify D:\cases\C-0001
trace report D:\cases\C-0001 --out report.html
```

## Building from source

Requirements: [Rust](https://rustup.rs) (stable), [Node.js](https://nodejs.org) 20+, and for iPhone support [MSYS2](https://www.msys2.org).

```powershell
# 1. Helper programs (adb, smartctl, libimobiledevice) into app\src-tauri\binaries
C:\msys64\usr\bin\pacman -S --noconfirm mingw-w64-ucrt-x86_64-libimobiledevice
.\scripts\fetch-tools.ps1 -Msys2Root C:\msys64

# 2. Engine tests
cargo test --workspace

# 3. Desktop app (installer lands in app\src-tauri\target\release\bundle)
cd app
npm ci
npm run tauri build

# CLI only
cargo build --release -p trace-cli
```

`npm run dev` in `app/` opens the interface in a browser with demo data, which is useful for working on screens without hardware attached.

GitHub Actions (`.github/workflows/build.yml`) runs the engine tests against real FAT/exFAT/NTFS images on Linux, then builds the Windows installer and CLI on every push. Pushing a tag like `v0.1.0` publishes a GitHub release with the installer attached.

### Code signing

Unsigned installers show a "Windows protected your PC" warning, and because Trace reads raw disks, antivirus tools are more likely to flag it. For wider distribution, sign the installer (Azure Trusted Signing or a code-signing certificate) and configure `bundle.windows` signing in `app/src-tauri/tauri.conf.json`.

## Layout

```
crates/
  trace-core     hashing, evidence model, cases, audit log, HTML report
  trace-disk     drives, images, raw device access, hashed imaging, MBR/GPT
  trace-fs       FAT / exFAT / NTFS deleted file recovery
  trace-carve    structure-aware signature carving
  trace-sqlite   forensic SQLite reader: deleted rows, WAL, journals
  trace-mobile   Android (ADB), iPhone (libimobiledevice), encrypted backups, app parsers
  trace-health   S.M.A.R.T., health score, surface scan, temperature log
  trace-jobs     high-level jobs shared by the CLI and the app
  trace-cli      `trace` command-line tool
app/
  src/           React interface
  src-tauri/     Tauri desktop shell (Windows admin manifest, commands, events)
scripts/
  make-test-images.sh   builds FAT/exFAT/NTFS test images with deleted files (Linux)
  fetch-tools.ps1       downloads bundled helper programs (Windows)
```

## Responsible use

Only examine devices you own or have explicit permission to examine. Recovering someone else's data without authorisation is illegal in most countries.

## Licence

MIT for Trace's own code. Bundled third-party programs keep their own licences; see [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
