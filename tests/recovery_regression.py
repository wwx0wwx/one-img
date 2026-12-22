#!/usr/bin/env python3
"""OneImg Rust 照片方向和恢复可用性专项回归，基于 v0.1.2 的 tests/storage_regression.py。只启动本机临时实例，测试库由脚本新建并自动清理。
用法见 --help。需要 python3-requests、ImageMagick、rsync 和项目备份脚本。
没有失败时退出 0。发现回归时退出 1。脚本不会读取线上数据目录。
"""
import argparse
import contextlib
import os
from pathlib import Path
import re
import secrets
import shutil
import socket
import sqlite3
import subprocess
import tempfile
import time

import requests


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument('--repo', type=Path, default=Path('/home/one-img-rs-test'))
    ap.add_argument('--binary', type=Path, default=Path('/opt/oneimg-rs/oneimg-rs'))
    args = ap.parse_args()
    root, binary = args.repo.resolve(), args.binary.resolve()
    if not binary.is_file() or not (root / 'scripts/backup.sh').is_file():
        ap.error('请指定源码目录和编译好的二进制文件')
    failures = []
    os.umask(0o077)

    def check(name, ok, detail=''):
        print('通过' if ok else '失败', name, detail, flush=True)
        if not ok:
            failures.append(name)

    with tempfile.TemporaryDirectory(prefix='oi-rs-recovery-') as tmp:
        work = Path(tmp)
        data = work / 'source'
        with socket.socket() as probe:
            probe.bind(('127.0.0.1', 0))
            port = probe.getsockname()[1]
        base = 'http://127.0.0.1:' + str(port) + '/api/'
        env = dict(PATH=os.environ['PATH'], HOME=tmp, TMPDIR=tmp,
                   HOST='127.0.0.1', PORT=str(port), ONEIMG_BIN=str(binary),
                   ONEIMG_DATA_DIR=str(data), ONEIMG_FRONTEND_DIR=str(root / 'frontend'),
                   JWT_SECRET=secrets.token_hex(32), ONEIMG_SECRET_KEY=secrets.token_hex(32))
        client = requests.Session()
        client.trust_env = False

        def call(path, method='GET', **kw):
            r = client.request(method, base + path, timeout=20, **kw)
            r.raise_for_status()
            obj = r.json()
            return obj.get('data', obj)

        def upload(name, filename=None):
            f = work / name
            mime = {'.webp': 'image/webp', '.tiff': 'image/tiff',
                    '.jpg': 'image/jpeg', '.png': 'image/png'}[f.suffix]
            return call('upload/private', 'POST', files={'file': (filename or f.name, f.read_bytes(), mime)})

        def configure(quality, conversion='none'):
            rev = call('upload-policy')['revision']
            policy = dict(enableCompression=True, quality=quality, convertTo=conversion)
            call('upload-policy', 'PUT', json=dict(revision=rev, processing=policy))

        def file_for(item):
            return data / 'uploads' / item['filename']

        def make(name, *params):
            subprocess.run(['convert', *params, str(work / name)], env=env, check=True)

        # 构造 480 × 320 的 JPEG 测试图及标准 EXIF 方向 6，其显示尺寸应为 320 × 480。
        import struct
        make("portrait.jpg", "-size", "480x320", "-seed", "13", "plasma:fractal", "-quality", "99")
        photo = work / "portrait.jpg"
        raw = photo.read_bytes()
        if raw[:2] != bytes.fromhex("ffd8"):
            raise RuntimeError("生成 JPEG 失败")
        exif = b"Exif\0\0II" + struct.pack("<HIHHHIII", 42, 8, 1, 0x0112, 3, 1, 6, 0)
        photo.write_bytes(raw[:2] + bytes.fromhex("ffe1") + struct.pack(">H", len(exif)+2) + exif + raw[2:])

        def displayed(path):
            return subprocess.check_output(["convert", path, "-auto-orient", "-format", "%wx%h", "info:"],
                                           env=env, timeout=20).decode().strip()
        if displayed(photo) != "320x480":
            raise RuntimeError("输入样本缺少预期的 EXIF 方向")

        with tempfile.TemporaryFile() as log:
            p = subprocess.Popen([binary], cwd=work, env=env, stdout=log, stderr=subprocess.STDOUT)
            try:
                for _ in range(200):
                    if p.poll() is not None:
                        raise RuntimeError('隔离实例启动失败')
                    try:
                        if client.get(base + 'settings/public', timeout=1).ok:
                            break
                    except requests.RequestException:
                        pass
                    time.sleep(0.08)
                else:
                    raise RuntimeError('隔离实例没有按时就绪')
                match = re.search(rb'OneImg@[A-Za-z0-9_-]+', os.pread(log.fileno(), 65536, 0))
                if not match:
                    raise RuntimeError('已更改首次登录流程，请适配测试初始化')
                initial = match[0].decode()
                user = call('auth/login', 'POST', json=dict(username='oneimg-admin', password=initial))
                client.headers.update(Authorization='Bearer ' + user['token'])
                rotated = call('admin/password', 'PUT', json=dict(oldPassword=initial,
                               newPassword=secrets.token_urlsafe(24)))
                client.headers.update(Authorization='Bearer ' + rotated['token'])

                first = upload(photo.name)
                check("默认不压缩时原件不变", file_for(first).read_bytes() == photo.read_bytes())
                for target in ["none", "webp", "png"]:
                    configure(78, target)
                    out = file_for(upload(photo.name))
                    size = displayed(out)
                    check("竖图显示方向 " + target, size == "320x480", size)
            finally:
                client.close()
                if p.poll() is None:
                    p.terminate()
                    p.wait(timeout=15)

        def snapshot(source, name):
            folder = work / name
            result = subprocess.run(['bash', root / 'scripts/backup.sh'], env=dict(
                env, ONEIMG_DATA_DIR=str(source), BACKUP_ROOT=str(folder)),
                cwd=root, capture_output=True, timeout=45)
            if result.returncode:
                return None
            return next(folder.glob('20??????_??????'))

        def restore(stamp, name):
            dest = work / name
            subprocess.run(['bash', root / 'scripts/restore.sh', stamp, dest],
                           env=env, cwd=root, capture_output=True, check=True, timeout=45)
            return dest

        control = snapshot(data, 'baseline')
        if control is None:
            raise RuntimeError('正常备份未通过，先检查 rsync、flock 和编译产物')
        normal = restore(control, 'normal')
        check('正常备份恢复', all((normal / 'uploads' / x.name).read_bytes() == x.read_bytes()
                            for x in (data / 'uploads').iterdir()))

        # 只更改独立副本的 poster 列，保持源库及正常恢复点完整。
        damaged = work / "invalid-poster"
        shutil.copytree(normal, damaged)
        with contextlib.closing(sqlite3.connect(damaged / "db/media.db")) as db:
            changed = db.execute("UPDATE media SET poster=CAST('test' AS BLOB) WHERE _id=?", (first["id"],))
            if changed.rowcount != 1:
                raise RuntimeError("未命中测试行")
            db.commit()
        code = subprocess.run([binary, "check-data", damaged, "--strict"], env=env,
                              capture_output=True, timeout=15).returncode
        check("严格检查拒绝无法读取的 poster 字段", code != 0, f"退出码 {code}")
        check("备份拒绝无法读取的媒体行", snapshot(damaged, "invalid-backup") is None)

        def export_db(folder, dest):
            return subprocess.run([binary, "snapshot-db", folder / "db", dest], env=env,
                                  capture_output=True, timeout=30).returncode

        def contents(folder):
            return {f.name: f.read_bytes() for f in folder.glob("*.db")}

        dest = work / "output"
        if export_db(normal, dest) != 0:
            raise RuntimeError("正常导出失败")
        old = contents(dest)
        incomplete = work / "incomplete"
        shutil.copytree(normal, incomplete)
        with contextlib.closing(sqlite3.connect(incomplete / "db/users.db")) as db:
            db.execute("UPDATE users SET updatedAt='2026-01-01T00:00:00.000Z'")
            db.commit()
        (incomplete / "db/media.db").rename(incomplete / "db/held.test")
        code = export_db(incomplete, dest)
        changed = sorted(k for k, v in old.items() if contents(dest).get(k) != v)
        check("导出失败保留原有数据库快照", code != 0 and old == contents(dest), f"变化 {changed}")
    print('未通过项数', len(failures))
    return int(bool(failures))


if __name__ == '__main__':
    raise SystemExit(main())
