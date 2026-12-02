"""Append an initramfs archive so Ignition can read the live config locally."""
import pathlib
import sys

config = pathlib.Path(sys.argv[1]).read_bytes()
with open(sys.argv[2], 'ab') as initrd:
    def pad():
        initrd.write(b'\0' * (-initrd.tell() % 4))

    def entry(name, mode, data):
        pad()
        name = name.encode() + b'\0'
        fields = (0, mode, 0, 0, 1, 0, len(data), 0, 0, 0, 0, len(name), 0)
        initrd.write(b'070701' + ''.join(f'{field:08x}' for field in fields).encode())
        initrd.write(name)
        pad()
        initrd.write(data)
        pad()

    entry('usr/lib/ignition/user.ign', 0o100600, config)
    entry('TRAILER!!!', 0, b'')
