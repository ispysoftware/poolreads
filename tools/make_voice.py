"""Records src-tauri/voice.zip, the words the app says at the start of each part.

Only needed to change the voice or the words. Recordings that are already in the file are kept, so
remove the file first to make them all again. It uses the Kokoro speech model (Apache 2.0):

    pip install kokoro-onnx soundfile
    python make_voice.py kokoro-v1.0.onnx voices-v1.0.bin ../src-tauri/voice.zip

The two model files are on https://github.com/thewh1teagle/kokoro-onnx/releases
(model-files-v1.0). Needs ffmpeg on PATH, for making the MP3s.
"""

import subprocess
import sys
import zipfile

import numpy as np
from kokoro_onnx import Kokoro

VOICE, LANGUAGE, SPEED = "bm_george", "en-gb", 1.0
# Clips that came out unclear at the usual speed.
SPEEDS = {
    "8": 1.05, "9": 1.1, "10": 1.1, "68": 1.1, "72": 1.1, "83": 1.1,
    "chapter-1": 0.9, "chapter-36": 1.1, "part-9": 1.1, "track-4": 1.15,
}
# On their own these end in a hiss that sounds like an "s" ("one hours"), so more is said and then cut off.
THEN = {"hours-1": ". Ten minutes", "minutes-1": ", ten seconds"}

ONES = """zero one two three four five six seven eight nine ten eleven twelve thirteen fourteen
fifteen sixteen seventeen eighteen nineteen""".split()
TENS = "zero ten twenty thirty forty fifty sixty seventy eighty ninety".split()
# speech.rs lists the same names.
NAMED = {
    "opening-credits": "Opening credits", "closing-credits": "Closing credits", "credits": "Credits",
    "prologue": "Prologue", "epilogue": "Epilogue", "introduction": "Introduction", "foreword": "Foreword",
    "preface": "Preface", "afterword": "Afterword", "acknowledgements": "Acknowledgements",
    "dedication": "Dedication", "epigraph": "Epigraph", "interlude": "Interlude", "appendix": "Appendix",
    "conclusion": "Conclusion", "authors-note": "Author's note", "about-the-author": "About the author",
}


def words(n):
    if n < 20:
        return ONES[n]
    if n < 100:
        return TENS[n // 10] + (f"-{ONES[n % 10]}" if n % 10 else "")
    return f"{ONES[n // 100]} hundred"


def script():
    """Clip names and what each one says. 123 is "chapter-100-and" followed by "23", or by "hours-23"."""
    yield from NAMED.items()
    for n in range(1, 100):
        yield str(n), words(n)
    for kind in ("chapter", "part", "track"):
        for n in [*range(1, 100), *range(100, 1000, 100)]:
            yield f"{kind}-{n}", f"{kind.capitalize()} {words(n)}"
        for n in range(100, 1000, 100):
            yield f"{kind}-{n}-and", f"{kind.capitalize()} {words(n)} and"
    yield "beginning", "Beginning"
    for n in [*range(1, 100), *range(100, 1000, 100)]:
        yield f"hours-{n}", f"{words(n).capitalize()} hour{'s' if n > 1 else ''}"
    for n in range(100, 1000, 100):
        yield f"hours-{n}-and", f"{words(n).capitalize()} and"
    for n in range(1, 60):
        yield f"minutes-{n}", f"{words(n).capitalize()} minute{'s' if n > 1 else ''}"


def tidy(sound, rate):
    """Trims the quiet from both ends and sets every clip to the same loudness."""
    block = rate // 100
    level = np.array([np.sqrt(np.mean(sound[i:i + block] ** 2)) for i in range(0, len(sound), block)])
    loud = np.flatnonzero(level > level.max() * 0.02)
    sound = sound[max(0, loud[0] - 2) * block:(loud[-1] + 5) * block].copy()
    fade = np.linspace(0, 1, block)
    sound[:block] *= fade
    sound[-block:] *= fade[::-1]
    speaking = np.sqrt(np.mean(level[level > level.max() * 0.1] ** 2))
    return sound * min(0.1 / speaking, 0.95 / np.abs(sound).max())


def before_pause(sound, rate):
    """What comes before the longest pause."""
    block = rate // 100
    level = np.array([np.sqrt(np.mean(sound[i:i + block] ** 2)) for i in range(0, len(sound), block)])
    loud = np.flatnonzero(level > level.max() * 0.02)
    return sound[:(loud[np.argmax(np.diff(loud))] + 1) * block]


def record(kokoro, name, text):
    end = "" if name.endswith("-and") else "."
    sound, rate = kokoro.create(text + THEN.get(name, "") + end, voice=VOICE, speed=SPEEDS.get(name, SPEED), lang=LANGUAGE)
    if name in THEN:
        sound = before_pause(sound, rate)
    return subprocess.run(
        ["ffmpeg", "-v", "error", "-f", "f32le", "-ar", str(rate), "-ac", "1", "-i", "-",
         "-b:a", "48k", "-map_metadata", "-1", "-f", "mp3", "-"],
        input=tidy(sound, rate).astype("<f4").tobytes(), stdout=subprocess.PIPE, check=True).stdout


def main(model, voices, out):
    kokoro = Kokoro(model, voices)
    with zipfile.ZipFile(out, "a", zipfile.ZIP_STORED) as z:
        have = set(z.namelist())
        for name, text in script():
            if f"{name}.mp3" in have:
                continue
            z.writestr(zipfile.ZipInfo(f"{name}.mp3"), record(kokoro, name, text))
            print(name, flush=True)


if __name__ == "__main__":
    main(*sys.argv[1:])
