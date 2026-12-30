"""Create an explicit allowlisted Windows portable ZIP, never bundle user credentials."""
from pathlib import Path
from zipfile import ZipFile, ZIP_DEFLATED
from hashlib import sha256
import subprocess, json, sys
here = Path(__file__).resolve().parent
video, exe = map(Path, sys.argv[1:3])
if sha256(video.read_bytes()).hexdigest() != 'b9bbbb3acece000cbeec994f856649354e52c773807841e78908374b24d658fd':
    raise ValueError('Expected Gyan FFmpeg 9.1 essentials archive')
packages = json.loads(subprocess.check_output(['cargo','metadata','--offline','--locked','--format-version','1','--filter-platform','x86_64-pc-windows-gnu'],cwd=here))['packages']
version = next(p['version'] for p in packages if p['name'] == 'swiftlink-win')
suffix = f'-{version}' if '--versioned' in sys.argv else ''
out = here.parent / 'dist' / f'SwiftLink-Windows{suffix}-x64.zip'
out.parent.mkdir(exist_ok=True)
temp = out.with_suffix('.zip.tmp')
with ZipFile(temp,'w',ZIP_DEFLATED,compresslevel=2,strict_timestamps=False) as z, ZipFile(video) as src:
    z.write(exe,'SwiftLink/SwiftLink.exe')
    z.writestr('SwiftLink/START.txt', (here/'START.txt').read_text(encoding='utf8').replace('\n','\r\n').encode('utf-8-sig'))
    for name,dest in [('bin/ffmpeg.exe','ffmpeg.exe'),('LICENSE','licenses/FFmpeg-GPLv3.txt'),('README.txt','licenses/FFmpeg-build.txt')]:
        z.writestr('SwiftLink/'+dest,src.read('ffmpeg-9.1-essentials_build/'+name))
    for p in packages:
        if not p['source']: continue
        folder=Path(p['manifest_path']).parent
        for f in folder.iterdir():
            if f.is_file() and f.name.lower().startswith(('license','licence','notice','copying')):
                z.write(f,'SwiftLink/licenses/{}-{}/{}'.format(p['name'],p['version'],f.name))
temp.replace(out)
print(out,sha256(out.read_bytes()).hexdigest())
