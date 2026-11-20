# Image compatibility

The Rust scanner uses image 0.25 to decode the first image/frame, with no EXIF orientation transform, and ignores alpha when calculating grayscale. The Python original also opens the first frame and does not call exif_transpose.

The dHash implementation uses Pillow's RGB-to-L integer luminance coefficients (19595, 38470, 7471; 16-bit scale) and a separable Lanczos-3 filter with 22-bit fixed point weights. Both passes round/clamp to 8-bit samples. Generic image::imageops::resize(Lanczos3) was avoided because a floating-point intermediate can change threshold comparisons and therefore hash bits.

Primary references:

- [Pillow RGB conversion source](https://github.com/python-pillow/Pillow/blob/main/src/libImaging/Convert.c)
- [Pillow resampling source](https://github.com/python-pillow/Pillow/blob/main/src/libImaging/Resample.c)
- [image decoder documentation](https://docs.rs/image/0.25.9/image/struct.ImageReader.html)


Grouping preserves the original greedy algorithm, including exact groups preceding near groups and overlapping pairs. It does not silently replace it with connected components. Scan paths are sorted before processing so results are deterministic; original os.walk ordering was filesystem-dependent.

Decoder differences remain possible for unusual formats (CMYK JPEG, high-bit-depth multichannel TIFF, embedded profiles or damaged inputs). This corpus is characterization, not proof for every file Pillow can decode. Runtime has no Python, Pillow, Qt, or external process dependency.
