#!/usr/bin/env python3
"""OneImg Rust 存储回归。只启动本机临时实例，测试库由脚本新建并自动清理。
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

    with tempfile.TemporaryDirectory(prefix='oi-rs-storage-') as tmp:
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

        make('one.png', '-size', '92x44', 'xc:blue', '-depth', '8')
        make('photo.jpg', '-size', '500x330', '-seed', '13', 'plasma:fractal', '-quality', '97')
        make('photo.png', str(work / 'photo.jpg'))
        make('motion.webp', '-size', '160x92', 'xc:navy', 'xc:yellow', 'xc:red',
             '-set', 'delay', '50', '-loop', '0')
        make('scan.tiff', '-size', '160x92', 'xc:navy', 'xc:yellow', 'xc:red',
             '-depth', '8', '-type', 'TrueColor', '-compress', 'none')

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

                one = upload('one.png', 'InvoiceA.PNG')
                check('文件名大小写', one.get('originalName') == 'InvoiceA.PNG', one.get('originalName'))
                items = [upload('photo.jpg'), upload('motion.webp')]
                for item in items:
                    call('images/' + item['id'], 'DELETE')
                stats = call('settings/stats?refresh=true')
                expected = sum(file_for(item).stat().st_size for item in items)
                check('回收站大小', stats['deletedSize'] == expected and
                      stats['activeSize'] == file_for(one).stat().st_size,
                      f"预期 {expected} 实报 {stats['deletedSize']}")
                configure(80)
                for name in ['motion.webp', 'scan.tiff']:
                    path = file_for(upload(name))
                    frames = subprocess.check_output(['identify', '-format', '%n\n', path], env=env, stderr=subprocess.PIPE)
                    count = int(frames.splitlines()[0])
                    check(name + ' 多帧保留', count == 3, f'输入 3 输出 {count}')
                for name, target in [('photo.jpg', 'none'), ('photo.png', 'webp')]:
                    results = []
                    for quality in [25, 95]:
                        configure(quality, target)
                        results.append(file_for(upload(name)).read_bytes())
                    check('质量参数生效 ' + name + ' → ' + target,
                          results[0] != results[1], [len(x) for x in results])
                with contextlib.closing(sqlite3.connect(data / 'db/settings.db')) as lock:
                    lock.execute('BEGIN IMMEDIATE')
                    goal = 'storage-test'
                    response = client.put(base + 'settings', json={'appName': goal}, timeout=15)
                    lock.rollback()
                ok = response.ok and response.json().get('success')
                check('设置写入失败不会报成功', not ok or call('settings')['appName'] == goal,
                      f'HTTP {response.status_code}')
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
        with contextlib.closing(sqlite3.connect(data / 'db/ip_blacklist.db')) as db:
            db.execute('PRAGMA journal_mode=WAL')
            db.execute('PRAGMA wal_autocheckpoint=0')
            db.execute("INSERT INTO ip_blacklist (_id,ip,reason,createdAt) VALUES "
                       "('fixture','192.0.2.8','offline','2026-12-21')")
            db.commit()
            frozen = shutil.copytree(data, work / 'frozen')
        if not (frozen / 'db/ip_blacklist.db-wal').stat().st_size:
            raise RuntimeError('未生成 WAL 测试数据')
        result = snapshot(frozen, 'wal')
        if result:
            recovered = restore(result, 'restored')
            with contextlib.closing(sqlite3.connect(recovered / 'db/ip_blacklist.db')) as db:
                count = db.execute("SELECT COUNT(*) FROM ip_blacklist WHERE _id='fixture'").fetchone()[0]
            check('备份保留 WAL 中已提交的黑名单', count == 1, f'恢复 {count} 条')
        else:
            check('带 WAL 的停写快照可备份', False)
        for label in ['corrupt', 'badrow']:
            sample = shutil.copytree(data, work / label)
            if label == 'corrupt':
                (sample / 'db/ip_blacklist.db').write_bytes(b'bad test database' * 120)
            else:
                with contextlib.closing(sqlite3.connect(sample / 'db/media.db')) as db:
                    db.execute("UPDATE media SET size='bad'")
                    db.commit()
            code = subprocess.run([binary, 'check-data', sample, '--strict'], env=env,
                                  capture_output=True, timeout=10).returncode
            check('严格检查拒绝 ' + label, code != 0, f'退出码 {code}')
            check('备份拒绝 ' + label, snapshot(sample, label + '-backup') is None)

    print('未通过项数', len(failures))
    return int(bool(failures))


if __name__ == '__main__':
    raise SystemExit(main())
