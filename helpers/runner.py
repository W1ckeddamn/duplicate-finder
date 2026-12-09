"""Restricted JSON command entry point; analysis is always local and read-only."""
import argparse
import importlib.util
import json
import os
from pathlib import Path
import shutil
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))


def modules():
    import representations
    import semantic
    result = [representations, semantic]
    try:
        import media
        result.append(media)
    except ImportError as error:
        if error.name != "media":
            raise
    return result


def catalog():
    return [method for module in modules() for method in module.methods()]


def extract(path, method):
    source = Path(path)
    if not source.is_file() or source.is_symlink():
        raise ValueError("Input must be a regular file")
    for module in modules():
        if any(item["id"] == method for item in module.methods()):
            feature = module.extract(source, method)
            if not isinstance(feature, dict) or not isinstance(feature.get("data"), dict) or not feature.get("representation"):
                raise ValueError("Invalid representation schema")
            encoded = json.dumps(feature, ensure_ascii=True, allow_nan=False)
            if len(encoded.encode()) > 900000:
                raise ValueError("Representation exceeds protocol limit")
            return feature
    raise ValueError("Unknown method: " + method)


def capabilities():
    packages = ["PIL", "numpy", "scipy", "fitz", "openpyxl", "fontTools", "trimesh", "mido", "olefile", "py7zr", "zstandard", "xlrd", "odf", "yaml", "onnxruntime", "rawpy", "pillow_heif"]
    models = Path(os.environ.get("DUPLICATE_FINDER_MODELS", Path(__file__).resolve().parents[1] / "models"))
    return dict(python=sys.version.split()[0], methods=catalog(),
                packages={package: importlib.util.find_spec(package) is not None for package in packages},
                tools={name: shutil.which(name) for name in ["ffmpeg", "ffprobe", "soffice"]},
                models={kind: (models / (kind + ".onnx")).is_file() for kind in ["image", "audio"]})


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("command", choices=["methods", "capabilities", "extract", "batch", "thumbnail"])
    parser.add_argument("--method")
    parser.add_argument("--path")
    parser.add_argument("--request")
    parser.add_argument("--paths-json")
    args = parser.parse_args()
    if args.command == "methods":
        return catalog()
    if args.command == "capabilities":
        return capabilities()
    if args.command == "thumbnail":
        import media
        return media.thumbnail(Path(args.path))
    if not args.method:
        raise ValueError("Missing method")
    if args.command == "extract":
        return extract(args.path, args.method)
    if args.paths_json is not None:
        if len(args.paths_json.encode("utf-8")) > 128 * 1024:
            raise ValueError("Batch request exceeds limit")
        paths = json.loads(args.paths_json)
    else:
        request = Path(args.request)
        if request.stat().st_size > 128 * 1024:
            raise ValueError("Batch request exceeds limit")
        paths = json.loads(request.read_text(encoding="utf-8"))
    return extract_batch(paths, args.method)


def extract_batch(paths, method):
    if not isinstance(paths, list) or not 1 <= len(paths) <= 8 or not all(isinstance(path, str) and len(path) <= 4096 for path in paths):
        raise ValueError("Batch must contain 1..8 files")
    output = []
    for path in paths:
        try:
            output.append(dict(path=path, feature=extract(path, method)))
        except Exception as error:
            output.append(dict(path=path, error=f"{type(error).__name__}: {error}"))
    if len(json.dumps(output, ensure_ascii=True, allow_nan=False)) > 1000000:
        raise ValueError("Batch output too large; use individual extraction")
    return output


if __name__ == "__main__":
    try:
        print(json.dumps(main(), ensure_ascii=True, allow_nan=False, separators=(",", ":")))
    except Exception as error:
        print(f"{type(error).__name__}: {error}", file=sys.stderr)
        sys.exit(1)
