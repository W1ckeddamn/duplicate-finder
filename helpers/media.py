"""Bounded image, animation, audio and video representations; never downloads."""
import base64
import hashlib
import io
import json
import math
import os
from pathlib import Path
import shutil
import subprocess
import threading
import time

IMAGES = "jpg jpeg png bmp gif tif tiff webp avif heic heif jxl jp2 j2k psd exr hdr tga dds dng cr2 cr3 nef arw raf orf rw2 pef ico pnm qoi".split()
RAW = "dng cr2 cr3 nef arw raf orf rw2 pef".split()
AUDIO = "mp3 flac wav m4a aac alac ogg opus wma aif aiff ape wv au caf ac3 eac3 dts amr mka mod xm it s3m".split()
VIDEO = "mp4 mkv mov avi webm m4v wmv mpeg mpg ts mts m2ts 3gp".split()


def methods():
    result = []
    for name, label in [("image-pixels", "Изображения: декодированные RGBA8-пиксели"), ("image-oriented", "Изображения: повороты и отражения"), ("image-crop", "Изображения: обрезка и водяные знаки")]:
        result.append(dict(id=name, label=label, extensions=IMAGES, dependencies=["Pillow", "numpy", "rawpy:RAW", "pillow_heif:HEIF", "FFmpeg:fallback"]))
    result.append(dict(id="animation", label="Анимации: кадры и время", extensions=["gif", "webp", "png", "apng"], dependencies=["Pillow", "numpy"]))
    result.append(dict(id="svg-visual", label="SVG: растровый внешний вид", extensions=["svg"], dependencies=["PyMuPDF", "Pillow"]))
    for name, label in [("audio-pcm", "Музыка: декодированные PCM-сэмплы"), ("audio-fingerprint", "Музыка: аудиоотпечатки"), ("audio-fragment", "Музыка: поиск фрагмента")]:
        result.append(dict(id=name, label=label, extensions=AUDIO, dependencies=["FFmpeg", "numpy"]))
    for name, label in [("video-timeline", "Видео: временная последовательность"), ("video-fragment", "Видео: поиск фрагмента"), ("video-audio", "Видео: аудиодорожка")]:
        result.append(dict(id=name, label=label, extensions=VIDEO, dependencies=["FFmpeg", "numpy", "Pillow"]))
    return result


def command(args, cap=32 * 1024 * 1024, timeout=20):
    child = subprocess.Popen(args, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                             creationflags=0x08000000 if os.name == "nt" else 0)
    data = [bytearray(), bytearray()]
    over = threading.Event()

    def drain(stream, index, limit):
        while True:
            chunk = stream.read(65536)
            if not chunk:
                return
            remain = max(0, limit - len(data[index]))
            data[index].extend(chunk[:remain])
            if len(chunk) > remain:
                over.set()

    readers = [threading.Thread(target=drain, args=(child.stdout, 0, cap), daemon=True),
               threading.Thread(target=drain, args=(child.stderr, 1, 256 * 1024), daemon=True)]
    for reader in readers:
        reader.start()
    started = time.monotonic()
    try:
        while child.poll() is None:
            if over.is_set() or time.monotonic() - started > timeout:
                child.kill()
                raise ValueError("Media decoding exceeded time/output limit")
            time.sleep(.01)
        if child.returncode:
            raise ValueError(bytes(data[1]).decode("utf-8", "replace")[:400] or "Media decoding failed")
    finally:
        if child.poll() is None:
            child.kill()
        child.wait()
        for reader in readers:
            reader.join(timeout=1)
        child.stdout.close()
        child.stderr.close()
    if over.is_set():
        raise ValueError("Media output limit exceeded")
    return bytes(data[0])


def tool(name):
    value = os.environ.get("DUPLICATE_FINDER_" + name.upper()) or shutil.which(name)
    if not value:
        raise ValueError(name + " is required for this format")
    return value


def probe(path):
    value = json.loads(command([tool("ffprobe"), "-v", "error", "-protocol_whitelist", "file", "-show_format", "-show_streams", "-of", "json", "-i", str(path)], cap=256 * 1024))
    duration = float(value.get("format", {}).get("duration", 0))
    if not math.isfinite(duration) or duration <= 0:
        raise ValueError("Missing/invalid media duration")
    return value, duration


def metadata_description(metadata, duration):
    streams = metadata.get("streams", [])
    audio = next((s for s in streams if s.get("codec_type") == "audio"), {})
    video = next((s for s in streams if s.get("codec_type") == "video"), {})
    tags = metadata.get("format", {}).get("tags", {})
    text = f"{duration:.2f} с · {audio.get('codec_name') or video.get('codec_name', '?')}"
    if audio:
        text += f" · {audio.get('sample_rate', '?')} Гц · {audio.get('channels', '?')} кан."
    if video:
        text += f" · {video.get('width', '?')}×{video.get('height', '?')}"
    bitrate = metadata.get("format", {}).get("bit_rate")
    if bitrate:
        text += f" · {int(bitrate) // 1000} кбит/с"
    for name in ["artist", "title", "album"]:
        if name in tags:
            text += " · " + str(tags[name])[:120]
    return text


def open_image(path):
    from PIL import Image, ImageOps
    Image.MAX_IMAGE_PIXELS = 64_000_000
    try:
        import pillow_heif
        pillow_heif.register_heif_opener()
        import pillow_avif
    except ImportError:
        pass
    if Path(path).suffix.lower().lstrip(".") in RAW:
        try:
            import rawpy
            with rawpy.imread(str(path)) as raw:
                rgb = raw.postprocess(use_camera_wb=True, no_auto_bright=True, output_bps=8)
            image = Image.fromarray(rgb)
        except ImportError as error:
            raise ValueError("rawpy is required for full RAW decoding") from error
    else:
        try:
            with Image.open(path) as source:
                if source.width * source.height > 64_000_000:
                    raise ValueError("Image exceeds 64 million pixels")
                image = ImageOps.exif_transpose(source).convert("RGBA")
        except (OSError, SyntaxError):
            data = command([tool("ffmpeg"), "-v", "error", "-nostdin", "-protocol_whitelist", "file", "-i", str(path), "-frames:v", "1", "-f", "image2pipe", "-vcodec", "png", "pipe:1"], cap=64 * 1024 * 1024)
            with Image.open(io.BytesIO(data)) as decoded:
                image = decoded.convert("RGBA")
    if image.width * image.height > 64_000_000:
        raise ValueError("Image exceeds 64 million pixels")
    return image.convert("RGBA")


def dhash(image):
    import numpy as np
    from PIL import Image
    values = np.asarray(image.convert("L").resize((9, 8), Image.Resampling.LANCZOS))
    return sum(int(bit) << index for index, bit in enumerate((values[:, :-1] > values[:, 1:]).flat))


def appearance(image):
    import numpy as np
    rgb = np.asarray(image.convert("RGB").resize((32, 32)), dtype=np.float64) / 255
    gray = rgb @ np.array([.299, .587, .114])
    return rgb.mean(axis=(0, 1)).tolist(), float(gray.std())


def image_feature(path, method):
    from PIL import Image
    image = open_image(path)
    description = f"{image.width}×{image.height} · RGBA8 · ориентация учтена"
    if Path(path).suffix.lower().lstrip(".") in RAW:
        description += " · полная проявка RAW (не встроенное превью)"
    if method == "image-pixels":
        key = hashlib.sha256(f"{image.width}:{image.height}:RGBA8:".encode() + image.tobytes()).hexdigest()
        return dict(key=key, representation=method, data=dict(kind="canonical"), description=description)
    colors, contrast = appearance(image)
    if contrast < .015:
        raise ValueError("Too little texture for reliable approximate image matching; use pixel comparison")
    if method == "image-oriented":
        variants = [image, image.transpose(Image.Transpose.ROTATE_90), image.transpose(Image.Transpose.ROTATE_180), image.transpose(Image.Transpose.ROTATE_270)]
        variants += [item.transpose(Image.Transpose.FLIP_LEFT_RIGHT) for item in list(variants)]
        data = dict(kind="image", hashes=sorted(set(map(dhash, variants))), colors=colors, contrast=contrast)
    else:
        tiles = []
        for grid in [1, 2, 3, 4]:
            for row in range(grid):
                for column in range(grid):
                    tile = image.crop((column * image.width // grid, row * image.height // grid, (column + 1) * image.width // grid, (row + 1) * image.height // grid))
                    if appearance(tile)[1] >= .02:
                        tiles.append(dhash(tile))
        tiles = sorted(set(tiles))
        if len(tiles) < 4:
            raise ValueError("Insufficient distinct textured tiles for crop matching")
        data = dict(kind="image-crop", tiles=tiles, colors=colors, contrast=contrast)
    return dict(key=None, representation=method, data=data, description=description)


def animation(path):
    from PIL import Image
    hashes, times, colors, contrasts = [], [], [], []
    current = 0.0
    with Image.open(path) as image:
        count = getattr(image, "n_frames", 1)
        if not 2 <= count <= 256 or image.width * image.height > 16_000_000:
            raise ValueError("Animation must contain 2..256 frames and at most 16 MP per frame")
        for index in range(count):
            image.seek(index)
            frame = image.convert("RGBA")
            color, contrast = appearance(frame)
            hashes.append(dhash(frame)); times.append(current); colors.append(color); contrasts.append(contrast)
            current += max(.01, float(image.info.get("duration", 100)) / 1000)
    if max(contrasts) < .015:
        raise ValueError("No informative animated frames")
    return dict(key=None, representation="animation", description=f"{len(hashes)} кадров · {current:.2f} с · порядок и длительность",
                data=dict(kind="sequence", hashes=hashes, times=times, colors=colors, duration=current))


def audio_feature(path, method):
    import numpy as np
    metadata, duration = probe(path)
    description = metadata_description(metadata, duration)
    if method == "audio-pcm":
        if duration > 600:
            raise ValueError("Exact PCM comparison is limited to 600 seconds / 128 MiB decoded data")
        stream = next((s for s in metadata["streams"] if s.get("codec_type") == "audio"), None)
        if not stream:
            raise ValueError("No audio stream")
        pcm = command([tool("ffmpeg"), "-v", "error", "-nostdin", "-protocol_whitelist", "file", "-i", str(path), "-map", "0:a:0", "-c:a", "pcm_s32le", "-f", "s32le", "pipe:1"], cap=128 * 1024 * 1024)
        if not pcm:
            raise ValueError("Empty PCM")
        key = hashlib.sha256(f"{stream.get('sample_rate')}:{stream.get('channels')}:s32le:".encode() + pcm).hexdigest()
        return dict(key=key, representation=method, data=dict(kind="canonical", metadata=metadata), description=description + " · полные PCM-сэмплы")
    pcm = command([tool("ffmpeg"), "-v", "error", "-nostdin", "-protocol_whitelist", "file", "-i", str(path), "-map", "0:a:0", "-t", "600", "-ac", "1", "-ar", "11025", "-c:a", "pcm_f32le", "-f", "f32le", "pipe:1"], cap=28 * 1024 * 1024)
    signal = np.frombuffer(pcm, dtype="<f4").copy()
    if len(signal) < 22050 or not np.isfinite(signal).all():
        raise ValueError("Audio fingerprint needs at least two seconds of valid audio")
    hop, window = 2756, 4096
    blocks = [float(np.sqrt(np.mean(signal[i:i + hop] ** 2))) for i in range(0, len(signal), hop)]
    peak = max(blocks)
    active = [i for i, energy in enumerate(blocks) if energy > max(peak * .015, 1e-5)]
    if not active or peak < 1e-5:
        raise ValueError("Silence has no reliable audio fingerprint")
    first = active[0] * hop
    signal = signal[first:min(len(signal), (active[-1] + 1) * hop)]
    if len(signal) < window * 2:
        raise ValueError("Too little non-silent audio")
    frames = np.lib.stride_tricks.sliding_window_view(signal, window)[::hop]
    power = np.abs(np.fft.rfft(frames * np.hanning(window), axis=1)) ** 2
    frequencies = np.fft.rfftfreq(window, 1 / 11025)
    edges = np.geomspace(50, 5000, 66)
    bands = np.stack([power[:, (frequencies >= edges[i]) & (frequencies < edges[i + 1])].sum(axis=1) for i in range(65)], axis=1)
    bands = np.maximum(bands, bands.max(axis=1, keepdims=True) * 1e-5)
    hashes = [sum(int(bit) << i for i, bit in enumerate(row[:-1] > row[1:])) for row in bands]
    dominants = power.argmax(axis=1).astype(int).tolist()
    if len(set(hashes)) < 3 and max(dominants) - min(dominants) < 2:
        raise ValueError("Uniform tone is ambiguous; use exact PCM comparison")
    step = hop / 11025
    times = [(first + index * hop) / 11025 for index in range(len(hashes))]
    data = dict(kind="audio", hashes=hashes, dominants=dominants, times=times, duration=duration, active_duration=len(signal) / 11025, step=step,
                sampled=duration > 600, compared_seconds=min(duration, 600), metadata=metadata)
    if duration > 600:
        description += " · только первые 600 с"
    return dict(key=None, representation=method, data=data, description=description + " · спектральный отпечаток")


def video_feature(path, method):
    import numpy as np
    from PIL import Image
    if method == "video-audio":
        return audio_feature(path, method)
    metadata, duration = probe(path)
    step = .5 if method == "video-fragment" else max(.5, duration / 600)
    compared = min(duration, 600) if method == "video-fragment" else duration
    pixels = command([tool("ffmpeg"), "-v", "error", "-nostdin", "-protocol_whitelist", "file", "-i", str(path), "-map", "0:V:0", "-t", str(compared),
                      "-vf", f"fps={1 / step},scale=32:32:flags=area", "-frames:v", "1200", "-pix_fmt", "rgb24", "-f", "rawvideo", "pipe:1"], cap=4 * 1024 * 1024)
    count = len(pixels) // 3072
    if count < 4 or len(pixels) % 3072:
        raise ValueError("Video needs at least four sampled frames")
    frames = np.frombuffer(pixels, dtype=np.uint8).reshape(count, 32, 32, 3)
    hashes, colors, contrasts = [], [], []
    for frame in frames:
        image = Image.fromarray(frame)
        color, contrast = appearance(image)
        hashes.append(dhash(image)); colors.append(color); contrasts.append(contrast)
    if max(contrasts) < .015 or len(set(hashes)) < 2:
        raise ValueError("Uniform/static video is ambiguous; use byte-exact comparison")
    return dict(key=None, representation=method, description=metadata_description(metadata, duration) + (" · первые 600 с" if compared < duration else " · вся временная шкала"),
                data=dict(kind="video", hashes=hashes, colors=colors, times=[index * step for index in range(count)], duration=duration, step=step, sampled=compared < duration))


def extract(path, method):
    path = Path(path)
    if method not in {item["id"] for item in methods()}:
        raise ValueError("Unknown media method")
    if method.startswith("image-"):
        return image_feature(path, method)
    if method == "animation":
        return animation(path)
    if method == "svg-visual":
        import fitz
        from defusedxml import ElementTree
        if path.stat().st_size > 16 * 1024 * 1024:
            raise ValueError("SVG input exceeds limit")
        root = ElementTree.fromstring(path.read_bytes())
        for node in root.iter():
            if node.tag.rsplit("}", 1)[-1] in ("script", "foreignObject"):
                raise ValueError("Active SVG content is not supported")
            for attribute, value in node.attrib.items():
                if attribute.rsplit("}", 1)[-1] in ("href", "src") and not value.startswith(("#", "data:image/")):
                    raise ValueError("External SVG resources are not loaded")
                if "url(" in value.lower() and "url(#" not in value.lower():
                    raise ValueError("External SVG styles are not loaded")
        document = fitz.open(path)
        page = document[0]
        if not math.isfinite(page.rect.width * page.rect.height) or page.rect.width * page.rect.height * 4 > 16_000_000:
            raise ValueError("SVG render exceeds pixel limit")
        pixmap = page.get_pixmap(matrix=fitz.Matrix(2, 2), alpha=True)
        if pixmap.width * pixmap.height > 16_000_000:
            raise ValueError("SVG render exceeds pixel limit")
        key = hashlib.sha256(f"{pixmap.width}:{pixmap.height}:".encode() + pixmap.samples).hexdigest()
        return dict(key=key, representation=method, data=dict(kind="canonical"), description="SVG: пиксели при масштабе 2×")
    if method.startswith("audio-"):
        return audio_feature(path, method)
    return video_feature(path, method)


def thumbnail(path):
    """Small bounded preview plus source properties; never a comparison key."""
    from PIL import Image, ImageDraw, ImageFont
    path = Path(path)
    extension = path.suffix.lower().lstrip(".")
    description = f"{path.stat().st_size / 1024:.1f} КБ"
    image = None
    if extension in ("pdf", "svg"):
        if path.stat().st_size > 64 * 1024 * 1024:
            raise ValueError("Preview input limit exceeded")
        if extension == "svg":
            extract(path, "svg-visual")  # same active/external-resource checks
        import pymupdf
        with pymupdf.open(path) as document:
            if document.needs_pass or not len(document):
                raise ValueError("Encrypted or empty document")
            page = document[0]
            scale = min(480 / max(page.rect.width, 1), 360 / max(page.rect.height, 1))
            pixmap = page.get_pixmap(matrix=pymupdf.Matrix(scale, scale), colorspace=pymupdf.csRGB, alpha=False)
            image = Image.frombytes("RGB", (pixmap.width, pixmap.height), pixmap.samples)
            description += f" · страница 1 / {len(document)}"
    elif extension in ("docx", "pptx", "xlsx", "odt", "odp", "ods"):
        import zipfile
        with zipfile.ZipFile(path) as archive:
            entry = next((name for name in archive.namelist() if name.lower() in ("docprops/thumbnail.jpeg", "docprops/thumbnail.png", "thumbnails/thumbnail.png")), None)
            if entry:
                member = archive.getinfo(entry)
                if member.file_size > 1024 * 1024 or member.flag_bits & 1:
                    raise ValueError("Invalid embedded preview")
                with Image.open(io.BytesIO(archive.read(entry))) as source:
                    image = source.convert("RGB")
                description += " · встроенная миниатюра"
    elif extension in ("ttf", "otf", "woff", "woff2"):
        image = Image.new("RGB", (480, 160), "white")
        font = ImageFont.truetype(str(path), 48)
        ImageDraw.Draw(image).text((10, 40), "Aa Бб 0123", font=font, fill="black")
        description += " · образец шрифта"
    elif extension in AUDIO + VIDEO:
        metadata, duration = probe(path)
        description = metadata_description(metadata, duration)
        try:
            png = command([tool("ffmpeg"), "-v", "error", "-nostdin", "-protocol_whitelist", "file", "-i", str(path), "-frames:v", "1", "-vf", "scale=480:360:force_original_aspect_ratio=decrease", "-f", "image2pipe", "-vcodec", "png", "pipe:1"], cap=1024 * 1024, timeout=5)
            with Image.open(io.BytesIO(png)) as source:
                image = source.convert("RGB")
        except (ValueError, OSError):
            pass  # Audio without an attached cover is still a valid preview.
    else:
        image = open_image(path)
        description += f" · {image.width}×{image.height}"
    png = None
    if image is not None:
        image.thumbnail((480, 360))
        output = io.BytesIO(); image.save(output, format="PNG")
        png = base64.b64encode(output.getvalue()).decode("ascii")
        if len(png) > 950000:
            raise ValueError("Preview output limit exceeded")
    return dict(png=png, description=description)
