"""Local, pinned ONNX encoders. No downloads or remote code during inference."""
import functools
import hashlib
import math
import os
from pathlib import Path
import shutil
import subprocess
import threading
import time

PINS = {
    "image": "583fd1110a514667812fee7d684952aaf82a99b959760c8d7dca7e0ab9839299",
    "audio": "3fcff2c8824e7bcb83a983f2a49edab3b60cbcf4872ac70efee517355173bd1f",
}


def methods():
    images = "jpg jpeg png bmp gif tif tiff webp avif heic heif jxl jp2 j2k psd exr hdr tga dds dng cr2 cr3 nef arw raf orf rw2 pef".split()
    audio = "mp3 flac wav m4a aac ogg opus wma aif aiff ape wv au caf ac3 eac3 dts amr mka".split()
    return [dict(id="semantic-image", label="Смысловое сходство изображений (CLIP)", extensions=images, dependencies=["onnxruntime", "Pillow", "image.onnx"]),
            dict(id="semantic-audio", label="Смысловое сходство звука (CLAP)", extensions=audio, dependencies=["onnxruntime", "numpy", "FFmpeg", "audio.onnx"])]


@functools.lru_cache(maxsize=2)
def session(kind):
    import onnxruntime as ort
    folder = Path(os.environ.get("DUPLICATE_FINDER_MODELS", Path(__file__).resolve().parents[1] / "models"))
    path = folder / (kind + ".onnx")
    if not path.is_file():
        raise ValueError(f"Local model {path.name} missing; run tools/setup-content.ps1 -WithModels")
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(block)
    checksum = digest.hexdigest()
    if checksum != PINS[kind]:
        raise ValueError("Unrecognized model checksum; expected the reviewed pinned encoder")
    options = ort.SessionOptions()
    options.intra_op_num_threads = 2
    options.inter_op_num_threads = 1
    options.log_severity_level = 3
    model = ort.InferenceSession(str(path), sess_options=options, providers=["CPUExecutionProvider"])
    expected = "pixel_values" if kind == "image" else "input_features"
    output = "image_embeds" if kind == "image" else "audio_embeds"
    if [item.name for item in model.get_inputs()] != [expected] or output not in [item.name for item in model.get_outputs()]:
        raise ValueError("Unexpected encoder tensor contract")
    return model, checksum


def image_tensor(path):
    import numpy as np
    from PIL import Image, ImageOps
    try:
        import pillow_heif
        pillow_heif.register_heif_opener()
    except ImportError:
        pass
    with Image.open(path) as source:
        image = ImageOps.exif_transpose(source).convert("RGB")
        if image.width * image.height > 64_000_000:
            raise ValueError("Image exceeds semantic pixel limit")
        scale = 224 / min(image.size)
        image = image.resize((max(224, int(image.width * scale)), max(224, int(image.height * scale))), Image.Resampling.BICUBIC)
        x = (image.width - 224) // 2
        y = (image.height - 224) // 2
        data = np.asarray(image.crop((x, y, x + 224, y + 224)), dtype=np.float32) / 255
    data = (data - np.array([.48145466, .4578275, .40821073], np.float32)) / np.array([.26862954, .26130258, .27577711], np.float32)
    return np.ascontiguousarray(data.transpose(2, 0, 1)[None])


def _bounded_command(args, cap=3 * 1024 * 1024, timeout=15):
    process = subprocess.Popen(args, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                               creationflags=0x08000000 if os.name == "nt" else 0)
    buffers = [bytearray(), bytearray()]
    exceeded = threading.Event()

    def drain(stream, index, limit):
        while True:
            chunk = stream.read(8192)
            if not chunk:
                break
            available = max(0, limit - len(buffers[index]))
            buffers[index].extend(chunk[:available])
            if len(chunk) > available:
                exceeded.set()

    readers = [threading.Thread(target=drain, args=(process.stdout, 0, cap), daemon=True),
               threading.Thread(target=drain, args=(process.stderr, 1, 256 * 1024), daemon=True)]
    for reader in readers:
        reader.start()
    started = time.monotonic()
    try:
        while process.poll() is None:
            if exceeded.is_set() or time.monotonic() - started > timeout:
                process.kill()
                raise ValueError("Semantic decoder output/time limit exceeded")
            time.sleep(.01)
        if process.returncode:
            raise ValueError(bytes(buffers[1]).decode("utf-8", "replace")[:300] or "Audio decoding failed")
    finally:
        if process.poll() is None:
            process.kill()
        process.wait()
        for reader in readers:
            reader.join(timeout=1)
        process.stdout.close()
        process.stderr.close()
    if exceeded.is_set():
        raise ValueError("Semantic decoder output limit exceeded")
    return bytes(buffers[0])


def audio_samples(path):
    import json
    import numpy as np
    tool = os.environ.get("DUPLICATE_FINDER_FFMPEG") or shutil.which("ffmpeg")
    probe = os.environ.get("DUPLICATE_FINDER_FFPROBE") or shutil.which("ffprobe")
    if not tool or not probe:
        raise ValueError("FFmpeg and FFprobe are required for audio semantic search")
    metadata = json.loads(_bounded_command([probe, "-v", "error", "-protocol_whitelist", "file", "-show_entries", "format=duration", "-of", "json", "-i", str(path)], cap=65536))
    duration = float(metadata.get("format", {}).get("duration", 0))
    start = max(0, (duration - 10) / 2) if math.isfinite(duration) else 0
    data = _bounded_command([tool, "-v", "error", "-nostdin", "-protocol_whitelist", "file", "-ss", str(start), "-i", str(path), "-map", "0:a:0", "-t", "10", "-ac", "1", "-ar", "48000", "-c:a", "pcm_f32le", "-f", "f32le", "pipe:1"])
    signal = np.frombuffer(data, dtype="<f4").copy()
    if not len(signal) or not np.all(np.isfinite(signal)) or float(np.sqrt(np.mean(signal * signal))) < 1e-5:
        raise ValueError("Empty, silent or invalid audio has no semantic fingerprint")
    return signal


def audio_tensor(signal):
    import numpy as np
    signal = np.asarray(signal, dtype=np.float32)
    if not signal.size:
        raise ValueError("Empty audio")
    if len(signal) < 480000:
        signal = np.tile(signal, 480000 // len(signal))
        signal = np.pad(signal, (0, 480000 - len(signal)))
    signal = signal[:480000]
    padded = np.pad(signal, (512, 512), mode="reflect")
    frames = np.lib.stride_tricks.sliding_window_view(padded, 1024)[::480]
    window = .5 - .5 * np.cos(2 * np.pi * np.arange(1024) / 1024)
    power = np.abs(np.fft.rfft(frames * window, axis=1)) ** 2

    def mel(hz):
        return np.where(hz < 1000, 3 * hz / 200, 15 + 27 * np.log(np.maximum(hz, 1e-20) / 1000) / np.log(6.4))

    edges = np.linspace(mel(np.array(50.)), mel(np.array(14000.)), 66)
    hz = np.where(edges < 15, 200 * edges / 3, 1000 * np.exp((edges - 15) * np.log(6.4) / 27))
    frequencies = np.arange(513) * 48000 / 1024
    filters = np.maximum(0, np.minimum((frequencies[:, None] - hz[:-2]) / (hz[1:-1] - hz[:-2]),
                                      (hz[2:] - frequencies[:, None]) / (hz[2:] - hz[1:-1])))
    filters *= 2 / (hz[2:] - hz[:-2])
    features = 10 * np.log10(np.maximum(power @ filters, 1e-10))
    return np.ascontiguousarray(features[None, None], dtype=np.float32)


def extract(path, method):
    import numpy as np
    kind = "image" if method == "semantic-image" else "audio" if method == "semantic-audio" else None
    if kind is None:
        raise ValueError("Unknown semantic method")
    model, checksum = session(kind)
    tensor = image_tensor(path) if kind == "image" else audio_tensor(audio_samples(path))
    name = "pixel_values" if kind == "image" else "input_features"
    output = "image_embeds" if kind == "image" else "audio_embeds"
    vector = np.asarray(model.run([output], {name: tensor})[0][0], dtype=np.float64)
    norm = np.linalg.norm(vector)
    if vector.shape != (512,) or not np.isfinite(vector).all() or norm <= 1e-12:
        raise ValueError("Invalid model embedding")
    return dict(key=None, representation=method, description=f"Локальная {'CLIP' if kind == 'image' else 'CLAP'}: смысловое сходство, не точная копия",
                data=dict(kind="embedding", vector=(vector / norm).tolist(), model=checksum, preprocessing="v1-center-window"))
