"""Packs the model files into a Debian package (an ar file with two tar files), without dpkg."""
import io, os, sys, tarfile, hashlib, time
out, licence, model, senses = sys.argv[1:]
version = "0.1.0"; now = int(time.time()); where = "usr/share/swooplet/models/"
files = [(model, where + "Swooplet-Omni-2B.Q4_K_M.gguf"), (senses, where + "mmproj-Swooplet-Omni-2B.Q4_K_M.gguf"), (licence, "usr/share/doc/swooplet-model/copyright")]
size = sum(os.path.getsize(a) for a, _ in files)
control = f"""Package: swooplet-model
Version: {version}
Architecture: all
Maintainer: kareem-g <66156712+kareem-g@users.noreply.github.com>
Installed-Size: {size // 1024}
Section: utils
Priority: optional
Homepage: https://github.com/kareem-g/swooplet
Description: The model for Swooplet (Swooplet-Omni-2B, 4-bit)
 A fine-tuned version of LFM3-Omni-2B by Liquid AI, changed by training it on
 computer use. LFM Open License v1.0, see /usr/share/doc/swooplet-model/copyright.
"""
def info(name, size, folder=False):
    t = tarfile.TarInfo("./" + name); t.size = size; t.mtime = now; t.uname = t.gname = "root"; t.mode = 0o755 if folder else 0o644
    if folder: t.type = tarfile.DIRTYPE
    return t
def md5(p):
    h = hashlib.md5()
    with open(p, "rb") as f:
        while b := f.read(1 << 22): h.update(b)
    return h.hexdigest()
sums = "".join(f"{md5(a)}  {b}\n" for a, b in files)
c = io.BytesIO()
with tarfile.open(fileobj=c, mode="w:gz", format=tarfile.GNU_FORMAT) as t:
    for n, x in [("control", control), ("md5sums", sums)]: t.addfile(info(n, len(x.encode())), io.BytesIO(x.encode()))
c = c.getvalue()
def head(name, size): return f"{name:<16}{now:<12}{0:<6}{0:<6}{'100644':<8}{size:<10}`\n".encode()
with open(out, "wb") as o:
    o.write(b"!<arch>\n" + head("debian-binary", 4) + b"2.0\n" + head("control.tar.gz", len(c)) + c + b"\n" * (len(c) % 2))
    at = o.tell(); o.write(head("data.tar", 0)); start = o.tell()
    class Out:                                          # tarfile counts from here
        def write(self, b): return o.write(b)
        def tell(self): return o.tell() - start
    with tarfile.open(fileobj=Out(), mode="w", format=tarfile.GNU_FORMAT) as t:
        made = set()
        for a, b in files:
            for i in range(1, b.count("/") + 1):
                d = "/".join(b.split("/")[:i])
                if d not in made: made.add(d); t.addfile(info(d + "/", 0, True))
            with open(a, "rb") as f: t.addfile(info(b, os.path.getsize(a)), f)
    size = o.tell() - start
    if size % 2: o.write(b"\n")
    o.seek(at); o.write(head("data.tar", size))
print(out, os.path.getsize(out) / 1e6, "MB")
