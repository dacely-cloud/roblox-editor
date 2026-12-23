#!/usr/bin/env python3
"""Cut assets/sounds/*.flac from the CC0 recordings named in assets/sounds/files.tsv.

usage: character-sounds.py CLIPS_DIR OUT_DIR   (needs numpy and ffmpeg)

CLIPS_DIR holds FSD50K's copies of the recordings as <Freesound id>.wav, 44.1 kHz.
Everything heard is a recording: this only cuts, resamples, filters, fades and
mixes. The levels are set against Roblox's own files at the volume and speed its
RbxCharacterSounds plays them with (docs/NEXA-PREVIEW.md, "Character sounds").
"""
import os, subprocess, sys, wave

# The work is small: numpy must not take a whole machine for it.
for name in ("OMP_NUM_THREADS", "OPENBLAS_NUM_THREADS", "MKL_NUM_THREADS"):
    os.environ.setdefault(name, "2")
import numpy as np

R = 44100
# Lengths of the built-in sounds, in samples (media_decode.rs).
STEPS, JUMP, LAND, GET_UP, FALL, SWIM, SPLASH, DEATH = 109440, 14976, 11520, 25344, 441000, 215424, 104832, 14654
CLIPS, OUT = sys.argv[1:3]


def clip(name, start=0.0, end=None):
    with wave.open(f"{CLIPS}/{name}.wav") as w:
        assert (w.getframerate(), w.getsampwidth()) == (R, 2), name
        x = np.frombuffer(w.readframes(w.getnframes()), "<i2").reshape(-1, w.getnchannels()).mean(1) / 32768
    return x[int(start * R) : None if end is None else int(end * R)].copy()


def slower(x, k):
    """Play `x` k times as slow: the script plays loops faster than recorded."""
    n, m = len(x), int(round(len(x) * k))
    pad = 512
    x = np.concatenate([np.zeros(pad), x, np.zeros(pad)])
    big = int(round(len(x) * k))
    X = np.fft.rfft(x)
    Y = np.zeros(big // 2 + 1, complex)
    c = min(len(X), len(Y))
    Y[:c] = X[:c]
    return np.fft.irfft(Y, big)[int(pad * k) :][:m] * (big / len(x))


def eq(x, points):
    """Gains in dB at frequencies, straight lines between them on a log scale, no phase shift."""
    pad = R // 4
    X = np.fft.rfft(np.concatenate([np.zeros(pad), x, np.zeros(pad)]))
    f = np.fft.rfftfreq(len(x) + 2 * pad, 1 / R)
    hz, db = zip(*points)
    g = np.interp(np.log(np.maximum(f, 1)), np.log(hz), db)
    return np.fft.irfft(X * 10 ** (g / 20), len(x) + 2 * pad)[pad : pad + len(x)]


def fade(x, a, b):
    """Raised cosine ramps of a and b seconds."""
    a, b = int(a * R), int(b * R)
    x = x.copy()
    if a:
        x[:a] *= 0.5 - 0.5 * np.cos(np.pi * np.arange(a) / a)
    if b:
        x[-b:] *= 0.5 + 0.5 * np.cos(np.pi * np.arange(b) / b)
    return x


def put(out, x, at, wrap=False):
    i = int(at * R)
    if wrap:
        np.add.at(out, (i + np.arange(len(x))) % len(out), x)
    else:
        n = min(len(x), len(out) - i)
        out[i : i + n] += x[:n]


def env(x, ms=2):
    f = R * ms // 1000
    m = len(x) // f
    return np.sqrt((x[: m * f].reshape(m, f) ** 2).mean(1)) + 1e-9


def loud(x):
    """Level of the loudest 50 ms, in dB."""
    return 20 * np.log10(env(x, 50).max()) if len(x) > R // 10 else 20 * np.log10(np.sqrt((x**2).mean()))


def at(x, db):
    return x * 10 ** ((db - loud(x)) / 20)


def footfalls():
    """The single steps of somebody running in sneakers on linoleum (sturmankin)."""
    x = eq(clip("272547"), [(30, -40), (55, -6), (90, 5), (180, 6), (300, 2), (500, 0), (2500, 2), (6000, 4), (14000, 5)])
    e = env(x)
    top = np.percentile(e, 99.5)
    on, last = [], -999
    for i in range(5, len(e) - 5):
        if e[i : i + 5].max() > 0.12 * top and e[i] > 2 * e[i - 5 : i].mean() and i - last > 130:
            on.append(i)
            last = i
    # Between the first and the last strides, where the pace is even.
    on = [i for i in on if 1.2 < i * 0.002 < 15.2]
    steps = []
    for i in on:
        s = x[int((i * 0.002 - 0.012) * R) :][: int(0.30 * R)]
        # The heel, then the toe 60 to 130 ms later. Where the toe is nearly as loud
        # it would be heard as a double step, so it is turned down to 15 dB below.
        v = 20 * np.log10(env(s, 4))
        k = 13 + int(v[13:50].argmax())
        toe = v[k] - v[:12].max()
        down = min(0.0, -15 - toe)
        g = np.interp(np.arange(len(s)) / R, [(k * 4 - 14) / 1000, (k * 4 - 3) / 1000], [0, down])
        steps.append((toe, loud(s), i, s * 10 ** (g / 20)))
    mid = np.median([s[1] for s in steps])
    return [s for s in steps if abs(s[1] - mid) < 5], steps


def footsteps():
    good, every = footfalls()
    # 26 steps in five lengths: 3.88 a second at the script's 1.85, the pace of the
    # default R15 run at WalkSpeed 16 (0.625 s a cycle at 1.21 times, 3.87 a second).
    count, out = 26, np.zeros(STEPS * 5)
    good = sorted(sorted(good, key=lambda s: s[0])[:count], key=lambda s: s[2])
    assert len(good) == count, len(good)
    gap = len(out) / R / count
    for n, (_, level, _, s) in enumerate(good):
        s = slower(s, 1.5)[: int(0.40 * R)]
        s = fade(s, 0.006, 0.22)
        # Half of the recorded difference between the steps stays.
        s = s * 10 ** ((-30.5 + (level - np.median([g[1] for g in good])) * 0.5 - loud(s)) / 20)
        # Nobody steps like a clock: up to 12 ms early or late (6 ms as heard).
        put(out, s, 0.045 + n * gap + [0, 0.007, -0.004, 0.011, -0.009, 0.003, -0.012][n % 7] * (n > 0), wrap=True)
    return out


def step(n):
    return sorted(footfalls()[0], key=lambda s: s[0])[n][3]


def jump():
    """The push off the ground, and the jacket moving."""
    out = np.zeros(JUMP)
    put(out, at(fade(eq(step(2)[: int(0.12 * R)], [(200, 0), (3000, -4), (12000, -10)]), 0.002, 0.08), -30), 0.004)
    put(out, at(fade(clip("97167", 4.16, 4.46), 0.05, 0.2), -28), 0.02)
    return fade(out, 0, 0.05)


def land():
    """Somebody hitting the ground, and both sneakers 18 ms apart."""
    out = np.zeros(LAND * 2)
    put(out, at(fade(clip("389665", 0.44, 0.95), 0.004, 0.25), -23), 0.0)
    put(out, at(fade(step(0), 0.002, 0.15), -25), 0.004)
    put(out, at(fade(step(1), 0.002, 0.15), -27), 0.022)
    return fade(out, 0, 0.08)


def get_up():
    """A leather jacket, and one foot set down."""
    out = np.zeros(GET_UP)
    put(out, at(fade(clip("97167", 3.84, 4.40), 0.03, 0.2), -31), 0.0)
    put(out, at(fade(step(3)[: int(0.2 * R)], 0.002, 0.12), -35), 0.33)
    return fade(out, 0, 0.05)


def death():
    """A body falling: first the knees on carpet, then the whole weight."""
    out = np.zeros(DEATH * 3)
    put(out, at(fade(clip("133282", 0.13, 0.55), 0.01, 0.2), -21), 0.0)
    put(out, at(fade(eq(clip("346692", 0.47, 1.25), [(60, -7), (150, 0), (1000, 4), (8000, 6)]), 0.003, 0.3), -16), 0.17)
    put(out, at(fade(clip("97167", 3.84, 4.5), 0.05, 0.3), -31), 0.15)
    return fade(out, 0, 0.2)


def splash():
    """Somebody jumping into a pool, over the deeper splash of a jump into a harbour."""
    out = np.zeros(SPLASH)
    a, b = clip("320330", 2.42, 4.80), clip("212143", 0.0, 1.98)
    put(out, at(fade(a, 0.004, 0.9), -17), 0.0)
    put(out, at(fade(eq(b, [(100, 0), (600, 0), (4000, -8), (16000, -14)]), 0.004, 0.6), -20), 0.0)
    return fade(out, 0, 0.5)


def swim():
    """Paddle strokes in a lake, each another one, a little uneven."""
    names = ["316568", "316581", "316593", "316574", "316582", "316571", "316579", "316570", "316595", "316594", "316589"]
    out = np.zeros(SWIM * 2)
    gap = len(out) / R / len(names)
    for n, name in enumerate(names):
        s = slower(clip(name), 1.35)
        s = at(fade(s[: int(gap * 2.2 * R)], 0.10, 0.75), -33 + [0, -1.5, 0.5, -1, 0, -2, 1, -0.5][n % 8])
        put(out, s, n * gap + [0.02, 0.07, 0, 0.05, 0.09, 0, 0.03][n % 7], wrap=True)
    return out


def level_out(x, seconds, keep):
    """Take the slow swells of a recording down to `keep` of what they are."""
    w = int(seconds * R)
    y, h = np.pad(x**2, w, mode="reflect"), np.hanning(w) / np.hanning(w).sum()
    n = 1 << (len(y) + w).bit_length()
    p = np.fft.irfft(np.fft.rfft(y, n) * np.fft.rfft(h, n), n)[w // 2 : w // 2 + len(y)][w:-w]
    p = np.maximum(p, 0)
    g = (np.sqrt(p) + 1e-9) ** (keep - 1)
    return x * g / np.median(g)


def falling():
    """Strong wind at a beach at night with the gusts of a ruin's wind in it. The
    script loops 2 to 9 s, a bare Sound 0 to 10 s, so both ends run on smoothly."""
    mix, a, b = R, 2 * R, 9 * R
    base = level_out(clip("392663", 4.0, 15.0), 1.2, 0.5)
    base = eq(base, [(40, -30), (80, -12), (150, -3), (300, 0), (600, 6), (1200, 11), (3000, 10), (6000, 6), (12000, 4)])
    gust = level_out(clip("69509"), 1.2, 0.8)
    gust = np.concatenate([gust, gust[::-1]])[: len(base)]
    gust = eq(gust, [(40, -30), (80, -12), (200, 0), (700, 0), (1500, -14), (4000, -40)])
    wind = base / np.sqrt((base**2).mean()) + 0.7 * gust / np.sqrt((gust**2).mean())
    before, x = wind[:mix], wind[mix : mix + FALL]
    # Equal power: the two sides are not the same sound.
    t = np.arange(mix) / mix * np.pi / 2
    up, down = np.sin(t), np.cos(t)
    out = x.copy()
    # The second before 9 s turns into the second before 2 s, goes on as the sound
    # does after 2 s, and turns into the wind before the start.
    out[b - mix : b] = x[b - mix : b] * down + x[a - mix : a] * up
    out[b:] = x[a : a + mix] * down + before * up
    return out / np.sqrt((out**2).mean())


def write(name, x, db=0.0, bits=16):
    x = x * 10 ** (db / 20)
    assert abs(x).max() < 0.8, f"{name} would clip: {abs(x).max()}"
    # Triangular noise of one step, so that the quiet ends do not turn into buzz.
    # Digital silence stays silence.
    rng = np.random.default_rng(1)
    d = np.where(x == 0, 0, rng.random(len(x)) - rng.random(len(x)))
    # Fewer bits for water and wind, whose own noise is 40 dB above the last one kept.
    low = 1 << (16 - bits)
    pcm = (np.round(x * 32767 / low + d).astype("<i2") * low).astype("<i2").tobytes()
    subprocess.run(["ffmpeg", "-v", "error", "-y", "-f", "s16le", "-ar", str(R), "-ac", "1", "-i", "-", "-map_metadata", "-1",
                    "-fflags", "+bitexact", "-flags:a", "+bitexact", "-c:a", "flac", "-compression_level", "12", f"{OUT}/{name}.flac"],
                   input=pcm, check=True)


if __name__ == "__main__":
    os.makedirs(OUT, exist_ok=True)
    write("footsteps", footsteps())
    write("jump", jump())
    write("land", land())
    write("get_up", get_up())
    write("falling", falling(), -41, bits=14)
    write("swim", swim(), bits=14)
    write("splash", splash(), bits=14)
    write("death", death())
