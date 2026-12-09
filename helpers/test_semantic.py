import tempfile
import unittest
from pathlib import Path
import numpy as np
from PIL import Image
import semantic


class SemanticTests(unittest.TestCase):
    def test_audio_tensor_shape_and_repeat_padding(self):
        signal = np.sin(np.arange(48000) * .03).astype(np.float32)
        result = semantic.audio_tensor(signal)
        self.assertEqual(result.shape, (1, 1, 1001, 64))
        self.assertEqual(result.dtype, np.float32)
        self.assertTrue(np.isfinite(result).all())
        np.testing.assert_allclose(result, semantic.audio_tensor(np.tile(signal, 10)), atol=1e-5)
        with self.assertRaises(ValueError):
            semantic.audio_tensor([])

    def test_image_encoder_is_local_finite_and_stable(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "image.png"
            Image.new("RGB", (300, 180), (20, 120, 200)).save(path)
            self.assertEqual(semantic.image_tensor(path).shape, (1, 3, 224, 224))
            first = semantic.extract(path, "semantic-image")
            second = semantic.extract(path, "semantic-image")
            vector = np.array(first["data"]["vector"])
            self.assertAlmostEqual(float(np.linalg.norm(vector)), 1, places=5)
            np.testing.assert_allclose(vector, second["data"]["vector"], atol=1e-6)

    def test_audio_encoder_tensor_contract(self):
        model, _ = semantic.session("audio")
        tensor = semantic.audio_tensor(np.sin(np.arange(480000, dtype=np.float32) * .01))
        result = model.run(["audio_embeds"], {"input_features": tensor})[0]
        self.assertEqual(result.shape, (1, 512))
        self.assertTrue(np.isfinite(result).all())


if __name__ == "__main__":
    unittest.main()
