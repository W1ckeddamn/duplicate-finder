import tempfile
import unittest
from pathlib import Path
import wave
import numpy as np
from PIL import Image, ImageDraw
import media


class MediaTests(unittest.TestCase):
    def test_lossless_transcode_and_lossy_fingerprint(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            rate = 44100
            t = np.arange(rate * 5) / rate
            signal = .3 * np.sin(2 * np.pi * (180 * t + 90 * t * t)) + .12 * np.sin(2 * np.pi * 760 * t)
            with wave.open(str(root / "source.wav"), "wb") as stream:
                stream.setnchannels(1); stream.setsampwidth(2); stream.setframerate(rate)
                stream.writeframes((signal * 32767).astype("<i2").tobytes())
            for name, codec in [("copy.flac", "flac"), ("lossy.mp3", "libmp3lame")]:
                media.command([media.tool("ffmpeg"), "-v", "error", "-nostdin", "-i", str(root / "source.wav"), "-c:a", codec, str(root / name)])
            self.assertEqual(media.extract(root / "source.wav", "audio-pcm")["key"], media.extract(root / "copy.flac", "audio-pcm")["key"])
            a = media.extract(root / "source.wav", "audio-fingerprint")["data"]["hashes"]
            b = media.extract(root / "lossy.mp3", "audio-fingerprint")["data"]["hashes"]
            self.assertLess(np.mean([(x ^ y).bit_count() / 64 for x, y in zip(a, b)]), .08)

    def test_exif_orientation_and_watermark(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            image = Image.fromarray(np.random.default_rng(5).integers(0, 256, (128, 160, 3), dtype=np.uint8))
            exif = Image.Exif(); exif[274] = 6
            image.save(root / "exif.png", exif=exif)
            image.transpose(Image.Transpose.ROTATE_270).save(root / "upright.png")
            self.assertEqual(media.extract(root / "exif.png", "image-pixels")["key"], media.extract(root / "upright.png", "image-pixels")["key"])
            image.save(root / "a.png")
            marked = image.copy(); ImageDraw.Draw(marked).rectangle((0, 0, 10, 8), fill="white"); marked.save(root / "marked.png")
            a = media.extract(root / "a.png", "image-crop")["data"]["tiles"]
            b = media.extract(root / "marked.png", "image-crop")["data"]["tiles"]
            self.assertGreaterEqual(len(set(a) & set(b)), 4)

    def test_svg_rejects_external_references_before_rendering(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "external.svg"
            path.write_text('<svg xmlns="http://www.w3.org/2000/svg"><image href="https://example.invalid/private.png"/></svg>')
            with self.assertRaisesRegex(ValueError, "External"):
                media.extract(path, "svg-visual")
    def test_rotations_reflections_and_crop_features(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            rng = np.random.default_rng(15)
            image = Image.fromarray(rng.integers(0, 256, (128, 160, 3), dtype=np.uint8))
            image.save(root / "a.png")
            image.transpose(Image.Transpose.ROTATE_90).save(root / "b.png")
            a = media.extract(root / "a.png", "image-oriented")
            b = media.extract(root / "b.png", "image-oriented")
            self.assertEqual(a["data"]["hashes"], b["data"]["hashes"])
            image.crop((0, 0, 80, 64)).save(root / "crop.png")
            a = media.extract(root / "a.png", "image-crop")
            b = media.extract(root / "crop.png", "image-crop")
            self.assertGreaterEqual(len(set(a["data"]["tiles"]) & set(b["data"]["tiles"])), 4)
            Image.new("RGB", (64, 64), "red").save(root / "solid.png")
            with self.assertRaises(ValueError):
                media.extract(root / "solid.png", "image-oriented")

    def test_pixel_comparison_ignores_metadata_but_not_pixels(self):
        from PIL.PngImagePlugin import PngInfo
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            image = Image.new("RGB", (16, 16), "red")
            image.save(root / "a.png")
            info = PngInfo(); info.add_text("comment", "new tags")
            image.save(root / "b.png", pnginfo=info)
            self.assertEqual(media.extract(root / "a.png", "image-pixels")["key"], media.extract(root / "b.png", "image-pixels")["key"])
            image.putpixel((0, 0), (0, 0, 0)); image.save(root / "b.png")
            self.assertNotEqual(media.extract(root / "a.png", "image-pixels")["key"], media.extract(root / "b.png", "image-pixels")["key"])

    def test_audio_gain_silence_and_exact_pcm(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            t = np.arange(44100 * 4) / 44100
            signal = .3 * np.sin(2 * np.pi * (220 * t + 30 * t * t))
            def save(name, data):
                with wave.open(str(root / name), "wb") as stream:
                    stream.setnchannels(1); stream.setsampwidth(2); stream.setframerate(44100)
                    stream.writeframes((data * 32767).astype("<i2").tobytes())
            save("a.wav", signal); save("b.wav", np.r_[np.zeros(44100), signal * .4, np.zeros(44100)])
            first = media.extract(root / "a.wav", "audio-fingerprint")
            second = media.extract(root / "b.wav", "audio-fingerprint")
            self.assertLessEqual(abs(len(first["data"]["hashes"]) - len(second["data"]["hashes"])), 1)
            differences = [(a ^ b).bit_count() for a, b in zip(first["data"]["hashes"], second["data"]["hashes"])]
            self.assertLess(float(np.mean(differences)), 5)
            self.assertGreater(second["data"]["times"][0], .5)
            self.assertNotEqual(media.extract(root / "a.wav", "audio-pcm")["key"], media.extract(root / "b.wav", "audio-pcm")["key"])
            save("silence.wav", np.zeros(44100 * 3))
            with self.assertRaises(ValueError):
                media.extract(root / "silence.wav", "audio-fingerprint")

class CodecCorpusTests(unittest.TestCase):
    """Real local codecs: regression guards for discriminative extracted evidence."""
    @classmethod
    def setUpClass(cls):
        cls.folder = tempfile.TemporaryDirectory()
        cls.root = Path(cls.folder.name)
        cls.features = {}
        rate = 22050
        cls.rate = rate
        # Unequal note lengths and harmonics make order independently observable.
        parts = []
        for index, frequency in enumerate([220, 392, 294, 523, 330, 659, 247, 440]):
            t = np.arange(int(rate * (.65 + index % 3 * .1))) / rate
            envelope = np.minimum(t * 25, 1) * np.minimum((t[-1] - t) * 25, 1)
            parts.append(envelope * (.28 * np.sin(2*np.pi*frequency*t) + .1*np.sin(2*np.pi*frequency*2*t)))
        cls.signal = np.concatenate(parts)
        cls.save_audio('music.wav', cls.signal)
        cls.save_audio('gain.wav', np.r_[np.zeros(rate), cls.signal*.25, np.zeros(rate)])
        cls.save_audio('reordered.wav', np.concatenate(parts[::-1]))
        cls.save_audio('notes.wav', .3*np.sin(2*np.pi*(100*np.arange(len(cls.signal))/rate + 40*(np.arange(len(cls.signal))/rate)**2)))
        cls.save_audio('fragment.wav', cls.signal[rate:rate*5])
        for name, args in [('music.mp3', ['-c:a', 'libmp3lame', '-b:a', '96k']), ('music.m4a', ['-c:a', 'aac', '-b:a', '96k']), ('music.flac', ['-c:a', 'flac'])]:
            cls.ffmpeg(['-i', str(cls.root/'music.wav'), *args, str(cls.root/name)])
        # Actual moving, textured test sources; encode twice with different codec/resolution.
        cls.ffmpeg(['-f','lavfi','-i','testsrc2=size=160x120:rate=12:duration=8','-c:v','libx264','-pix_fmt','yuv420p',str(cls.root/'video.mp4')])
        cls.ffmpeg(['-i',str(cls.root/'video.mp4'),'-vf','scale=128:96','-c:v','mpeg4','-q:v','4',str(cls.root/'reencoded.avi')])
        cls.ffmpeg(['-i',str(cls.root/'video.mp4'),'-ss','2','-t','4','-c:v','libx264',str(cls.root/'clip.mp4')])
        cls.ffmpeg(['-f','lavfi','-i','testsrc=size=160x120:rate=12:duration=8','-c:v','libx264','-pix_fmt','yuv420p',str(cls.root/'different.mp4')])

    @classmethod
    def tearDownClass(cls):
        cls.folder.cleanup()

    @classmethod
    def ffmpeg(cls, args):
        media.command([media.tool('ffmpeg'), '-v','error','-nostdin','-y',*args], timeout=20)

    @classmethod
    def save_audio(cls, name, signal):
        with wave.open(str(cls.root/name), 'wb') as stream:
            stream.setnchannels(1); stream.setsampwidth(2); stream.setframerate(cls.rate)
            stream.writeframes((signal*32767).astype('<i2').tobytes())

    @classmethod
    def feature(cls, name, method):
        key = (name, method)
        if key not in cls.features:
            cls.features[key] = media.extract(cls.root/name, method)
        return cls.features[key]['data']

    @staticmethod
    def distance(a, b):
        return float(np.mean([(x ^ y).bit_count()/64 for x,y in zip(a,b)]))

    def test_actual_lossy_codecs_preserve_spectral_evidence(self):
        source = self.feature('music.wav','audio-fingerprint')
        for name in ['music.mp3', 'music.m4a', 'gain.wav']:
            with self.subTest(codec=name):
                other = self.feature(name,'audio-fingerprint')
                self.assertLess(self.distance(source['hashes'],other['hashes']), .1)
                self.assertLess(float(np.mean(np.abs(np.array(source['dominants'][:len(other['dominants'])])-np.array(other['dominants'][:len(source['dominants'])])))), 3)
        self.assertEqual(media.extract(self.root/'music.wav','audio-pcm')['key'],media.extract(self.root/'music.flac','audio-pcm')['key'])
        self.assertNotEqual(media.extract(self.root/'music.wav','audio-pcm')['key'],media.extract(self.root/'music.mp3','audio-pcm')['key'])

    def test_different_notes_and_reordering_change_temporal_evidence(self):
        source = self.feature('music.wav','audio-fingerprint')
        for name in ['notes.wav','reordered.wav']:
            other = self.feature(name,'audio-fingerprint')
            count = min(len(source['dominants']),len(other['dominants']))
            a,b = np.array(source['dominants'][:count]),np.array(other['dominants'][:count])
            self.assertGreater(float(np.mean(np.abs(a-b)/(a+b+8) > .12)), .2)

    def test_video_reencode_and_fragment_preserve_sample_order(self):
        source = self.feature('video.mp4','video-fragment')
        reencoded = self.feature('reencoded.avi','video-fragment')
        clip = self.feature('clip.mp4','video-fragment')
        self.assertLess(self.distance(source['hashes'],reencoded['hashes']), .08)
        self.assertLess(self.distance(source['hashes'][4:],clip['hashes']), .08)
        self.assertEqual(clip['times'][0], 0)
        self.assertGreater(len(source['hashes']),len(clip['hashes']))
        other = self.feature('different.mp4','video-fragment')
        self.assertGreater(self.distance(source['hashes'],other['hashes']), .2)

    def test_corrupt_and_short_inputs_fail_without_features(self):
        path = self.root/'corrupt.mp4'; path.write_bytes(b'not a media container')
        for method in ['audio-pcm','audio-fingerprint','video-timeline','video-fragment','video-audio']:
            with self.subTest(method=method), self.assertRaises(ValueError):
                media.extract(path,method)
        self.save_audio('short.wav',np.zeros(self.rate))
        with self.assertRaisesRegex(ValueError,'two seconds'):
            media.extract(self.root/'short.wav','audio-fingerprint')

    def test_decoder_output_and_time_are_bounded(self):
        import sys
        with self.assertRaisesRegex(ValueError,'limit'):
            media.command([sys.executable,'-c','import sys; sys.stdout.buffer.write(b"x"*200000)'],cap=100)
        with self.assertRaisesRegex(ValueError,'limit'):
            media.command([sys.executable,'-c','import time; time.sleep(10)'],timeout=.1)

    def test_exact_pcm_rejects_overlong_input_before_decoding(self):
        self.ffmpeg(['-f','lavfi','-i','anullsrc=r=8000:cl=mono','-t','601','-c:a','flac',str(self.root/'long.flac')])
        with self.assertRaisesRegex(ValueError,'600 seconds'):
            media.extract(self.root/'long.flac','audio-pcm')

    def test_network_playlist_is_not_followed(self):
        from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
        import threading
        from unittest.mock import patch

        requests = []
        class Handler(BaseHTTPRequestHandler):
            def do_GET(self):
                requests.append(self.path)
                self.send_response(404)
                self.end_headers()

            def log_message(self, *args):
                pass

        server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            path = self.root/'network.m3u8'
            url = f'http://127.0.0.1:{server.server_port}/private.ts'
            path.write_text(f'#EXTM3U\n#EXT-X-TARGETDURATION:5\n#EXTINF:5,\n{url}\n#EXT-X-ENDLIST\n')
            # Spy preserves the actual process boundary and its network behavior.
            with patch.object(media, 'command', wraps=media.command) as command:
                with self.assertRaises(ValueError) as rejected:
                    media.extract(path,'audio-fingerprint')
            self.assertEqual(requests, [], 'decoder attempted an HTTP request')
            self.assertRegex(str(rejected.exception), r"Protocol 'http' not on whitelist")
            self.assertGreater(len(command.call_args_list), 0)
            for call in command.call_args_list:
                args = call.args[0]
                self.assertIn('-protocol_whitelist', args)
                self.assertEqual(args[args.index('-protocol_whitelist') + 1], 'file')
        finally:
            server.shutdown()
            server.server_close()
            thread.join(timeout=2)

    def test_animation_preserves_order_and_timing(self):
        rng = np.random.default_rng(72)
        frames = [Image.fromarray(rng.integers(0,256,(48,64,3),dtype=np.uint8)) for _ in range(4)]
        for name, sequence, duration in [('animation.gif',frames,[100,200,300,400]),('reverse.gif',frames[::-1],[400,300,200,100]),('retimed.gif',frames,[200]*4)]:
            sequence[0].save(self.root/name,save_all=True,append_images=sequence[1:],duration=duration,loop=0)
        source = media.extract(self.root/'animation.gif','animation')['data']
        reverse = media.extract(self.root/'reverse.gif','animation')['data']
        retimed = media.extract(self.root/'retimed.gif','animation')['data']
        np.testing.assert_allclose(source['times'],[0,.1,.3,.6],atol=1e-9)
        self.assertEqual(source['hashes'],reverse['hashes'][::-1])
        self.assertEqual(source['hashes'],retimed['hashes'])
        self.assertNotEqual(source['times'],retimed['times'])

    def test_audio_fragment_retains_enough_overlapping_evidence(self):
        source = self.feature('music.wav','audio-fragment')
        clip = self.feature('fragment.wav','audio-fragment')
        self.assertGreaterEqual(len(clip['hashes']), 8)
        # One second corresponds to four quarter-second hops, within one hop.
        self.assertLess(self.distance(source['hashes'][4:],clip['hashes']), .1)

    def test_uninformative_tone_and_static_video_are_rejected(self):
        t = np.arange(self.rate*3)/self.rate
        self.save_audio('tone.wav',.3*np.sin(2*np.pi*440*t))
        with self.assertRaisesRegex(ValueError,'Uniform tone'):
            media.extract(self.root/'tone.wav','audio-fingerprint')
        self.ffmpeg(['-f','lavfi','-i','color=red:size=64x64:duration=3','-c:v','libx264',str(self.root/'static.mp4')])
        with self.assertRaisesRegex(ValueError,'Uniform/static'):
            media.extract(self.root/'static.mp4','video-timeline')


if __name__ == "__main__":
    unittest.main()
