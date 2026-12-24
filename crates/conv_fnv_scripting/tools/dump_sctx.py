"""Dump every SCPT SCTX (and quest/info result script SCTX) from FO3/FNV plugins: one .geck file per SCPT."""
import struct, sys, zlib, pathlib

def walk(data, off, end, out, plugin):
    while off < end:
        sig = data[off:off+4]
        size = struct.unpack_from('<I', data, off+4)[0]
        if sig == b'GRUP':
            walk(data, off+24, off+size, out, plugin)
            off += size
            continue
        flags, formid = struct.unpack_from('<II', data, off+8)
        body = data[off+24:off+24+size]
        off += 24 + size
        if sig != b'SCPT':
            continue
        if flags & 0x40000:
            body = zlib.decompress(body[4:])
        p, eid, sctx = 0, None, None
        while p < len(body):
            st = body[p:p+4]; sz = struct.unpack_from('<H', body, p+4)[0]
            v = body[p+6:p+6+sz]; p += 6 + sz
            if st == b'EDID': eid = v.rstrip(b'\0').decode('latin-1')
            elif st == b'SCTX': sctx = v.rstrip(b'\0').decode('latin-1')
        if sctx:
            out.append((plugin, f'{formid & 0xFFFFFF:06X}', eid or 'NoEID', sctx))

out = []
for path in sys.argv[2:]:
    data = pathlib.Path(path).read_bytes()
    walk(data, 0, len(data), out, pathlib.Path(path).name)
dest = pathlib.Path(sys.argv[1]); dest.mkdir(parents=True, exist_ok=True)
for plugin, fid, eid, sctx in out:
    (dest / f'{plugin}__{fid}__{eid}.geck').write_text(sctx, encoding='utf-8')
print(len(out))
