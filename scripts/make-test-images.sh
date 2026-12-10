#!/usr/bin/env bash
# Builds FAT32, exFAT and NTFS test images with known files, some of them
# deleted, for the engine tests (crates/trace-fs/tests, crates/trace-carve/tests).
#
# Linux only. Needs root (loop mounts) and:
#   dosfstools exfatprogs exfat-fuse ntfs-3g python3 python3-pil
#
#   sudo scripts/make-test-images.sh
#
# Output in testdata/:
#   fat32.img exfat.img ntfs.img   the images
#   files/                         the original files
#   manifest.json                  "name": "sha256" for every original file
#   deleted.json                   "path inside the image": "sha256" for every deleted file
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="$ROOT/testdata"
SUDO=""
[ "$(id -u)" -ne 0 ] && SUDO="sudo"

rm -rf "$OUT"
mkdir -p "$OUT/files"

python3 - "$OUT/files" <<'PY'
import io, os, random, struct, sys, zipfile, zlib
from fractions import Fraction
from PIL import Image

out = sys.argv[1]
rnd = random.Random(2026)

def photo(name, w, h, seed, gps):
    r = random.Random(seed)
    img = Image.new("RGB", (w, h))
    px = img.load()
    for y in range(h):
        for x in range(w):
            px[x, y] = ((x * 3 + seed) % 256, (y * 2 + r.randrange(40)) % 256, (x ^ y) % 256)
    exif = Image.Exif()
    exif[0x010F] = "TraceTest"           # Make
    exif[0x0110] = "Camera 1"            # Model
    exif[0x0132] = "2026:11:28 14:03:12" # DateTime
    lat, lon = gps
    def dms(v):
        v = abs(v); d = int(v); m = int((v - d) * 60); s = round(((v - d) * 60 - m) * 60 * 100)
        return (Fraction(d), Fraction(m), Fraction(s, 100))
    exif[0x8825] = {1: "N" if lat >= 0 else "S", 2: dms(lat), 3: "E" if lon >= 0 else "W", 4: dms(lon)}
    img.save(os.path.join(out, name), "JPEG", quality=92, exif=exif.tobytes())

photo("IMG_0001.jpg", 640, 480, 1, (51.5072, -0.1276))
photo("IMG_0002.jpg", 480, 360, 2, (53.4808, -2.2426))

# PNG
w, h = 300, 200
raw = b"".join(b"\x00" + bytes(((x * 7 + y) % 256) for x in range(w * 3)) for y in range(h))
def chunk(t, d):
    return struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xFFFFFFFF)
png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(raw, 6)) + chunk(b"IEND", b"")
open(os.path.join(out, "screenshot.png"), "wb").write(png)

# WAV: 3 s of 16-bit mono tone with noise
import math
rate = 22050
samples = b"".join(struct.pack("<h", int(8000 * math.sin(i / 8.0)) + rnd.randrange(-500, 500)) for i in range(rate * 3))
wav = b"RIFF" + struct.pack("<I", 36 + len(samples)) + b"WAVEfmt " + struct.pack("<IHHIIHH", 16, 1, 1, rate, rate * 2, 2, 16) + b"data" + struct.pack("<I", len(samples)) + samples
open(os.path.join(out, "voice memo.wav"), "wb").write(wav)

# PDF with a correct xref table
text = "\n".join(f"({'Revenue line %d: %d' % (i, rnd.randrange(10**6))}) Tj T*" for i in range(400))
stream = f"BT /F1 9 Tf 40 800 Td 11 TL\n{text}\nET".encode()
objs = [b"<< /Type /Catalog /Pages 2 0 R >>", b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>",
        b"<< /Length %d >>\nstream\n" % len(stream) + stream + b"\nendstream", b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"]
pdf = bytearray(b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n")
offs = []
for i, o in enumerate(objs, 1):
    offs.append(len(pdf)); pdf += b"%d 0 obj\n" % i + o + b"\nendobj\n"
x = len(pdf)
pdf += b"xref\n0 %d\n0000000000 65535 f \n" % (len(objs) + 1) + b"".join(b"%010d 00000 n \n" % o for o in offs)
pdf += b"trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (len(objs) + 1, x)
open(os.path.join(out, "Quarterly report final.pdf"), "wb").write(bytes(pdf))

# XLSX (minimal but valid workbook)
rows = "".join(f'<row r="{r}"><c r="A{r}"><v>{r}</v></c><c r="B{r}"><v>{rnd.randrange(10**6)}</v></c></row>' for r in range(1, 600))
parts = {
    "[Content_Types].xml": '<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/></Types>',
    "_rels/.rels": '<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>',
    "xl/workbook.xml": '<?xml version="1.0" encoding="UTF-8"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Budget" sheetId="1" r:id="rId1"/></sheets></workbook>',
    "xl/_rels/workbook.xml.rels": '<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>',
    "xl/worksheets/sheet1.xml": f'<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>{rows}</sheetData></worksheet>',
}
buf = io.BytesIO()
with zipfile.ZipFile(buf, "w", zipfile.ZIP_DEFLATED) as z:
    for k, v in parts.items():
        z.writestr(zipfile.ZipInfo(k, (2026, 11, 20, 9, 0, 0)), v)
open(os.path.join(out, "Budget 2026.xlsx"), "wb").write(buf.getvalue())

open(os.path.join(out, "secret.txt"), "w").write("Meet at the north gate at 7.\n" * 6)
open(os.path.join(out, "keep.txt"), "w").write("This file is never deleted.\n" * 300)
PY

F="$OUT/files"
sha() { sha256sum "$1" | cut -d' ' -f1; }

{
  echo "{"
  first=1
  for f in "$F"/*; do
    [ $first -eq 1 ] || echo ","
    first=0
    printf '  "%s": "%s"' "$(basename "$f")" "$(sha "$f")"
  done
  echo
  echo "}"
} > "$OUT/manifest.json"

# Paths deleted in every image.
DELETED=(
  "DCIM/Camera/IMG_0001.jpg"
  "Documents/Quarterly report final.pdf"
  "Documents/Budget 2026.xlsx"
  "screenshot.png"
  "Recordings/voice memo.wav"
  "secret.txt"
)
{
  echo "{"
  first=1
  for p in "${DELETED[@]}"; do
    [ $first -eq 1 ] || echo ","
    first=0
    printf '  "%s": "%s"' "$p" "$(sha "$F/$(basename "$p")")"
  done
  echo
  echo "}"
} > "$OUT/deleted.json"

MNT="$(mktemp -d)"
populate() {
  local m="$1"
  $SUDO mkdir -p "$m/DCIM/Camera" "$m/Documents" "$m/Recordings" "$m/notes"
  $SUDO cp "$F/keep.txt" "$m/keep.txt"
  $SUDO cp "$F/IMG_0001.jpg" "$F/IMG_0002.jpg" "$m/DCIM/Camera/"
  $SUDO cp "$F/Quarterly report final.pdf" "$F/Budget 2026.xlsx" "$m/Documents/"
  $SUDO cp "$F/screenshot.png" "$m/"
  $SUDO cp "$F/voice memo.wav" "$m/Recordings/"
  $SUDO cp "$F/secret.txt" "$m/"
  echo "buy milk" | $SUDO tee "$m/notes/todo.txt" >/dev/null
  sync
  # Delete the files, then the now-empty Recordings folder.
  $SUDO rm "$m/DCIM/Camera/IMG_0001.jpg" "$m/Documents/Quarterly report final.pdf" "$m/Documents/Budget 2026.xlsx" "$m/screenshot.png" "$m/secret.txt"
  $SUDO rm -r "$m/Recordings"
  sync
}

# FAT32 (kernel driver if present, else mtools, which writes and deletes
# entries the same way DOS does)
truncate -s 64M "$OUT/fat32.img"
mkfs.vfat -F 32 -s 1 -n TRACEFAT "$OUT/fat32.img" >/dev/null
if $SUDO mount -t vfat -o loop "$OUT/fat32.img" "$MNT" 2>/dev/null; then
  populate "$MNT"
  $SUDO umount "$MNT"
else
  I="$OUT/fat32.img"
  export MTOOLS_SKIP_CHECK=1
  mmd -i "$I" ::/DCIM ::/DCIM/Camera ::/Documents ::/Recordings ::/notes
  mcopy -i "$I" "$F/keep.txt" ::/keep.txt
  mcopy -i "$I" "$F/IMG_0001.jpg" "$F/IMG_0002.jpg" ::/DCIM/Camera/
  mcopy -i "$I" "$F/Quarterly report final.pdf" "$F/Budget 2026.xlsx" ::/Documents/
  mcopy -i "$I" "$F/screenshot.png" ::/
  mcopy -i "$I" "$F/voice memo.wav" ::/Recordings/
  mcopy -i "$I" "$F/secret.txt" ::/
  echo "buy milk" > "$MNT/todo.txt" && mcopy -i "$I" "$MNT/todo.txt" ::/notes/todo.txt && rm "$MNT/todo.txt"
  mdel -i "$I" ::/DCIM/Camera/IMG_0001.jpg "::/Documents/Quarterly report final.pdf" "::/Documents/Budget 2026.xlsx" ::/screenshot.png ::/secret.txt
  mdeltree -i "$I" ::/Recordings
fi

# exFAT (kernel driver if present, else FUSE through a loop device)
truncate -s 64M "$OUT/exfat.img"
mkfs.exfat -L TRACEEX "$OUT/exfat.img" >/dev/null
if $SUDO mount -t exfat -o loop "$OUT/exfat.img" "$MNT" 2>/dev/null; then
  populate "$MNT"
  $SUDO umount "$MNT"
else
  LOOP="$($SUDO losetup -f --show "$OUT/exfat.img")"
  $SUDO mount.exfat-fuse "$LOOP" "$MNT"
  populate "$MNT"
  $SUDO umount "$MNT"
  $SUDO losetup -d "$LOOP"
fi

# NTFS
truncate -s 64M "$OUT/ntfs.img"
mkfs.ntfs -F -Q -q -L TRACENTFS "$OUT/ntfs.img" 2>/dev/null
$SUDO ntfs-3g "$OUT/ntfs.img" "$MNT"
populate "$MNT"
$SUDO umount "$MNT"

# NTFS with compression on (every file LZNT1-compressed), one file deleted
truncate -s 64M "$OUT/ntfs-compressed.img"
mkfs.ntfs -F -Q -q -C -L TRACECOMP "$OUT/ntfs-compressed.img" 2>/dev/null
python3 - "$F/log.txt" <<'PY'
import random, sys
r = random.Random(5)
open(sys.argv[1], "w").write("".join("line %d value %d\n" % (i, r.randrange(1000)) for i in range(40000)))
PY
printf '  "log.txt": "%s"\n' "$(sha "$F/log.txt")" > "$OUT/compressed.json"
$SUDO ntfs-3g -o compression "$OUT/ntfs-compressed.img" "$MNT"
$SUDO cp "$F/log.txt" "$MNT/log.txt"
sync
$SUDO rm "$MNT/log.txt"
$SUDO umount "$MNT"

rmdir "$MNT"
$SUDO chown -R "$(id -u):$(id -g)" "$OUT"
echo "Test images written to $OUT"
ls -la "$OUT"
