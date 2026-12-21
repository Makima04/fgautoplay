"""Read-only, local BlueStacks probe. Run only while ordinary capture is off."""
import argparse
from contextlib import contextmanager
import math
from pathlib import Path
import queue
import secrets
import statistics
import subprocess as sp
import threading
import time
from typing import NamedTuple

ROOT = Path(__file__).resolve().parents[2]
ADB = [str(ROOT / 'tools/platform-tools/adb'), '-s', '127.0.0.1:5555']
CLIENT = ROOT / 'rust/target/release/examples/scrcpy_demand'
clock = time.monotonic


def adb(*args):
    return sp.check_output([*ADB, *args], text=True, timeout=8).strip()


def check_idle():
    sessions = adb('shell', 'ps -ef')
    if 'com.genymobile.scrcpy.Server' in sessions:
        raise RuntimeError('Another capture is active. Leave it untouched.')


@contextmanager
def session(server):
    check_idle()
    scid = f'{secrets.randbelow(0x7ffffffe) + 1:08x}'
    remote = f'/data/local/tmp/fgo-probe-{scid}.jar'
    port = adb('forward', 'tcp:0', f'localabstract:scrcpy_{scid}')
    service = None
    try:
        adb('push', str(server), remote)
        service = sp.Popen([*ADB, 'shell', '-T', f'CLASSPATH={remote}', 'app_process', '/',
                            'com.genymobile.scrcpy.Server', '5.0.1', f'scid={scid}',
                            'audio=false', 'control=false', 'cleanup=false', 'tunnel_forward=true',
                            'send_device_meta=false', 'send_frame_meta=true', 'video_codec=h264',
                            'max_size=1920', 'max_fps=15', 'video_bit_rate=16000000',
                            'video_encoder=c2.android.avc.encoder'], stdin=sp.DEVNULL)
        with sp.Popen([str(CLIENT), port], stdout=sp.PIPE, stdin=sp.PIPE) as client:
            try:
                yield client
            finally:
                client.terminate()
                client.wait(timeout=3)
    finally:
        if service:
            try:
                service.wait(timeout=3)
            except sp.TimeoutExpired:
                # Match the random session name only, never the regular server.
                for line in adb('shell', 'ps -ef').splitlines():
                    if 'app_process / com.genymobile.scrcpy.Server' in line and f'scid={scid}' in line.split():
                        pid = int(line.split()[1])
                        adb('shell', 'kill', str(pid))
                service.terminate()
                service.wait(timeout=3)
        adb('forward', '--remove', f'tcp:{port}')
        adb('shell', 'unlink', remote)


class Frame(NamedTuple):
    ready: float
    mode: int
    requested: int
    produced: int
    pts: int

    def fresh(self, mode, previous, start, deadline):
        # Compare timestamps only within each clock domain.
        return (self.mode == mode and start <= self.ready <= deadline
                and self.pts > previous and 0 < self.requested <= self.pts <= self.produced
                and self.produced - self.pts <= 500_000)


def read_frames(stdout, frames):
    for line in stdout:
        frames.put(Frame(clock(), *map(int, line.split())))
    frames.put(None)


def cpu():
    # Android accounting units are clock ticks. macOS ps uses minutes:seconds.
    out = adb('shell', 'getconf CLK_TCK; for n in media.swcodec com.bilibili.fatego; '
              'do cat /proc/$(pidof $n)/stat; done').splitlines()
    freq = int(out[0])
    guest = {row.split()[0]: sum(map(int, row.split()[13:15])) / freq for row in out[1:]}
    host = sp.check_output(['ps', '-Aco', 'pid=,time=,comm='], text=True)
    pid, elapsed, _ = next(row.split() for row in host.splitlines() if row.endswith(' BlueStacks'))
    mac = sum(float(v)*60**i for i, v in enumerate(reversed(elapsed.split(':'))))
    if len(guest) != 2:
        raise RuntimeError('Need media.swcodec and FGO running')
    return clock(), {**guest, pid + ':host': mac}


class Probe:
    def __init__(self, client):
        self.client = client
        self.frames = queue.Queue()
        self.last_pts = 0
        self.seen = 0
        self.rejected = 0
        threading.Thread(target=read_frames, args=(client.stdout, self.frames), daemon=True).start()

    def receive(self, deadline):
        try:
            f = self.frames.get(timeout=max(0, deadline - clock()))
        except queue.Empty:
            return None
        if f is None:
            raise RuntimeError('decoder disconnected')
        self.seen += 1
        return f

    def drain(self, duration):
        deadline = clock() + duration
        while clock() < deadline:
            f = self.receive(deadline)
            if f is None:
                break
            self.last_pts = max(self.last_pts, f.pts)

    def send(self, mode):
        self.client.stdin.write(bytes([mode]))
        self.client.stdin.flush()

    def request(self, mode):
        start = clock()
        deadline = start + 0.45
        self.send(mode)
        while clock() < deadline:
            f = self.receive(deadline)
            if f is None:
                break
            fresh = f.fresh(mode, self.last_pts, start, deadline)
            self.last_pts = max(self.last_pts, f.pts)
            if fresh:
                return round((f.ready - start) * 1000, 2)
            self.rejected += 1
            if self.rejected <= 3:
                print('rejected', f)
        self.send(0)
        return None

    def phase(self, name, seconds):
        self.drain(0.4)
        t0, before = cpu()
        n = self.seen
        if name == 'demand':
            start = clock()
            samples = []
            for i in range(seconds * 2):
                samples.append(self.request(i + 1))
                self.drain(max(0, start + (i+1)*0.5 - clock()))
            good = sorted(v for v in samples if v is not None)
            print('latency_ms', samples)
            print('valid', len(good), 'timeouts', len(samples)-len(good), 'rejected', self.rejected)
            if good:
                print('p50', statistics.median(good), 'p95', good[math.ceil(.95*len(good))-1], 'max', max(good))
        else:
            self.drain(seconds)
        end, after = cpu()
        if list(before) != list(after):
            raise RuntimeError('Processes changed during sampling')
        usage = [round(100 * (after[k]-before[k]) / (end-t0), 2) for k in before]
        print(name, 's', seconds, 'decoded', self.seen-n, 'cpu(codec,game,BlueStacks)', usage)

    def run(self):
        first = self.receive(clock()+9)
        if not first:
            raise RuntimeError('No first frame')
        print('first', first, 'encoder_age_us', first.produced-first.pts)
        if not 0 <= first.produced-first.pts <= 500_000:
            raise RuntimeError('Cannot compare encoder and device clocks')
        self.last_pts = first.pts
        self.phase('continuous', 10)
        self.send(0)
        self.phase('paused', 10)
        self.phase('demand', 20)
        print('resume_ms', self.request(255))
        self.phase('resumed', 10)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('server', type=Path)
    with session(parser.parse_args().server) as proc:
        Probe(proc).run()
