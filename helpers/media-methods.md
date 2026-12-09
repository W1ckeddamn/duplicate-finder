# Media comparison methods and limits

All extraction is local. FFmpeg/FFprobe permit only the `file` input protocol; HTTP playlists are rejected. Decoding has a 20-second subprocess timeout, bounded stdout/stderr, and no interactive stdin. Tests use generated local fixtures, never downloaded recordings.

| Method | Representation and practical scope |
| --- | --- |
| image-pixels | SHA-256 of oriented RGBA8 dimensions and pixels. Metadata changes are ignored; lossy codecs generally change pixels. At most 64 million pixels. |
| image-oriented | Sets of 64-bit grayscale difference hashes over rotations/reflections, with mean color. Rejects low contrast images. Similarity is evidence, not pixel identity. |
| image-crop | Difference hashes of 1×1 through 4×4 grid tiles. Needs four distinct textured tiles; arbitrary crop geometry and large watermarks are not guaranteed. |
| animation | Ordered per-frame hashes/colors and frame start times; 2–256 frames, at most 16 MP/frame. Timing/order remain available to the matcher. |
| svg-visual | Exact rendered pixels at 2× scale. Rejects scripts, foreign objects, external references/styles and excessive render dimensions. Different rendering engines can disagree. |
| audio-pcm | SHA-256 of complete signed 32-bit decoded PCM plus sample rate/channel count. Lossless container/codec changes can match; gain, padding, resampling and lossy changes need not. Maximum 600 seconds and 128 MiB decoded PCM. |
| audio-fingerprint | Mono 11025 Hz spectral band hashes with dominant frequency, quarter-second hops, trimmed low-energy edges. First 600 seconds only. Needs at least two decoded seconds; rejects silence and uniform tones. |
| audio-fragment | Same extraction with fragment matching semantics. Evidence requires at least eight matching sampled frames and sufficient overlap in the Rust matcher. |
| video-timeline | 32×32 RGB frame hashes/colors; half-second sampling for short video, coarser sampling across long timelines, at most 1200 frames. Rejects uniform/static footage. |
| video-fragment | Half-second samples from the first 600 seconds, with offset alignment by the Rust matcher. Short/subframe inserts, speed changes and unmatched tails can be missed. |
| video-audio | Audio fingerprint of the first audio track; visual differences do not affect this method. Silent/missing tracks fail extraction. |

Audio spectral hashes alone are insufficient: different pitched content can have low Hamming distance. The matcher must preserve its dominant-frequency disagreement gate. The bounded prefix of long audio/fragment video is not a claim about an entire file. Video time precision is limited by sampling (normally ±0.5 seconds); audio by its approximately 0.25-second hop. Stereo downmixing and low resolution lose information. Similarity reports require human review before deletion.

Run the generated codec corpus with `tools/python/python.exe -m unittest discover -s helpers -p test_media.py -v`. MP3/AAC/H.264/MPEG-4 encoder availability depends on the local FFmpeg build; missing encoders fail the tests explicitly. The corpus covers reencoding, gain/padding, reordered/different notes, aligned video/audio fragments, different moving video, animation ordering/timing, corrupt media, uniform content, network playlist rejection and process output/time limits. It is a regression corpus, not a population-level accuracy estimate.
