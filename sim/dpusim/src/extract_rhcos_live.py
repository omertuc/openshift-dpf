"""Cache the QEMU-bootable kernel and initramfs from the RHCOS BlueField BFB."""
import fcntl
import pathlib
import shutil
import struct
import subprocess
import sys
import tempfile

cache = pathlib.Path(sys.argv[1])
url = sys.argv[2]
with cache.with_suffix('.lock').open('a') as lock:
    fcntl.flock(lock, fcntl.LOCK_EX)
    if cache.is_dir():
        sys.exit(0)
    with tempfile.TemporaryDirectory(dir=cache.parent) as staging:
        staging = pathlib.Path(staging)
        bfb = staging / 'rhcos.bfb'
        subprocess.run(['curl', '-fsSL', '--max-time', '300', '-o', bfb, url], check=True)
        esp = staging / 'esp.img'
        with bfb.open('rb') as source:
            while header := source.read(24):
                if len(header) != 24 or header[:4] != b'Bf\x02\x13':
                    break
                size, = struct.unpack_from('<I', header, 8)
                # Image 0x36 is the FAT EFI partition containing the live boot files.
                if header[7] == 0x36:
                    with esp.open('wb') as out:
                        while size:
                            data = source.read(min(size, 1024 * 1024))
                            if not data:
                                raise ValueError('truncated BFB EFI partition')
                            out.write(data)
                            size -= len(data)
                    break
                source.seek((size + 7) & ~7, 1)
        if not esp.is_file():
            raise ValueError('BFB has no EFI partition')
        boot = staging / 'boot'
        boot.mkdir()
        subprocess.run(['mcopy', '-i', esp, '::/EFI/BOOT/vmlinuz', '::/EFI/BOOT/initramfs.img', boot], check=True)
        boot.chmod(0o755)
        for file in boot.iterdir():
            file.chmod(0o644)
        boot.rename(cache)
