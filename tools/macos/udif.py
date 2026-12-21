#!/usr/bin/env python3
"""Ham disk görüntüsünü sıkıştırılmış Apple disk görüntüsüne (UDIF/UDZO, .dmg) sarar.

macOS araçları (hdiutil) olmayan bir ortamda .dmg üretmek içindir. Yapı:
  [zlib ile sıkıştırılmış veri parçaları][XML özellik listesi (blkx tablosu)][512 baytlık 'koly' sonu]
Üç sağlama toplamı da yazılır: her blkx için açılmış verinin CRC32'si, veri çatalının
CRC32'si ve blkx toplamlarının CRC32'si (ana toplam).
"""
import base64
import struct
import sys
import uuid
import zlib

SECTOR = 512
CHUNK_SECTORS = 2048  # 1 MiB

T_ZERO, T_RAW, T_ZLIB, T_END = 0x00000000, 0x00000001, 0x80000005, 0xFFFFFFFF


def checksum_field(crc):
    return struct.pack(">II", 2, 32) + struct.pack(">I", crc) + b"\0" * 124


def build(raw_path, out_path):
    raw = open(raw_path, "rb").read()
    if len(raw) % SECTOR:
        raw += b"\0" * (SECTOR - len(raw) % SECTOR)
    total = len(raw) // SECTOR
    data = bytearray()
    entries = []
    sector = 0
    step = CHUNK_SECTORS * SECTOR
    for off in range(0, len(raw), step):
        chunk = raw[off:off + step]
        n = len(chunk) // SECTOR
        if chunk.count(0) == len(chunk):
            entries.append((T_ZERO, sector, n, len(data), 0))
        else:
            comp = zlib.compress(chunk, 9)
            if len(comp) < len(chunk):
                entries.append((T_ZLIB, sector, n, len(data), len(comp)))
                data += comp
            else:
                entries.append((T_RAW, sector, n, len(data), len(chunk)))
                data += chunk
        sector += n
    entries.append((T_END, total, 0, len(data), 0))

    blkx_crc = zlib.crc32(raw) & 0xFFFFFFFF
    mish = struct.pack(">4sIQQQII24s", b"mish", 1, 0, total, 0, CHUNK_SECTORS + 8, 0, b"\0" * 24)
    mish += checksum_field(blkx_crc)
    mish += struct.pack(">I", len(entries))
    for t, s, n, o, l in entries:
        mish += struct.pack(">IIQQQQ", t, 0, s, n, o, l)
    assert len(mish) == 204 + 40 * len(entries)

    def b64(b):
        s = base64.b64encode(b).decode()
        return "\n".join("\t\t\t\t" + s[i:i + 68] for i in range(0, len(s), 68))

    name = "whole disk (unknown partition : 0)"
    xml = f"""<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
\t<key>resource-fork</key>
\t<dict>
\t\t<key>blkx</key>
\t\t<array>
\t\t\t<dict>
\t\t\t\t<key>Attributes</key>
\t\t\t\t<string>0x0050</string>
\t\t\t\t<key>CFName</key>
\t\t\t\t<string>{name}</string>
\t\t\t\t<key>Data</key>
\t\t\t\t<data>
{b64(mish)}
\t\t\t\t</data>
\t\t\t\t<key>ID</key>
\t\t\t\t<string>0</string>
\t\t\t\t<key>Name</key>
\t\t\t\t<string>{name}</string>
\t\t\t</dict>
\t\t</array>
\t\t<key>plst</key>
\t\t<array>
\t\t\t<dict>
\t\t\t\t<key>Attributes</key>
\t\t\t\t<string>0x0050</string>
\t\t\t\t<key>CFName</key>
\t\t\t\t<string></string>
\t\t\t\t<key>Data</key>
\t\t\t\t<data>
{b64(bytes(1032))}
\t\t\t\t</data>
\t\t\t\t<key>ID</key>
\t\t\t\t<string>0</string>
\t\t\t\t<key>Name</key>
\t\t\t\t<string></string>
\t\t\t</dict>
\t\t</array>
\t</dict>
</dict>
</plist>
""".encode()

    data_crc = zlib.crc32(bytes(data)) & 0xFFFFFFFF
    master_crc = zlib.crc32(struct.pack(">I", blkx_crc)) & 0xFFFFFFFF
    koly = struct.pack(">4sIIIQQQQQII16s", b"koly", 4, 512, 1, 0, 0, len(data), 0, 0, 1, 1, uuid.uuid4().bytes)
    koly += checksum_field(data_crc)
    koly += struct.pack(">QQ120s", len(data), len(xml), b"\0" * 120)
    koly += checksum_field(master_crc)
    koly += struct.pack(">IQIII", 1, total, 0, 0, 0)
    assert len(koly) == 512, len(koly)
    with open(out_path, "wb") as f:
        f.write(data)
        f.write(xml)
        f.write(koly)
    print(f"{out_path}: {len(raw) / 1e6:.1f} MB ham → {(len(data) + len(xml) + 512) / 1e6:.1f} MB, {len(entries) - 1} parça")


if __name__ == "__main__":
    build(sys.argv[1], sys.argv[2])
