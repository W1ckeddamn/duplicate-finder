"""Read-only document representations. The parent runs one extraction per child."""

import base64
import bz2
import configparser
import contextlib
import csv
import ctypes as C
import ctypes.util
import email
import email.policy
import gzip
import heapq
import hashlib
import importlib
import io
import json
import lzma
import math
import os
import posixpath
import re
import shutil
import sqlite3
import stat
import struct
import subprocess
import sys
import tarfile
import tempfile
import unicodedata
import xml.etree.ElementTree as ET
import zipfile
from collections import defaultdict
from fractions import Fraction
from html.parser import HTMLParser
from pathlib import Path, PurePosixPath
from urllib.parse import unquote, urlsplit

MIB = 1024 * 1024
MAX_INPUT = 64 * MIB
MAX_MEMBER = 32 * MIB
MAX_TOTAL = 128 * MIB
MAX_MEMBERS = 10000
MAX_CELLS = 250000
TEXT = "txt md markdown html htm json xml yaml yml py rs js ts jsx tsx c h cpp hpp cs java go sh ps1 rb php lua kt swift css toml ini log sql pdf docx doc rtf odt"
TABLE = "csv tsv xlsx xls ods"
OFFICE = "docx odt doc pptx odp ppt"
ARCH = "zip jar apk 7z rar tar tgz tbz tbz2 txz gz bz2 xz zst"
FONT = "ttf otf woff woff2"
MESH = "obj stl ply gltf glb"
CATALOG = {}


def define(method, label, extensions, dependencies=""):
    CATALOG[method] = dict(
        id=method,
        label=label,
        extensions=extensions.split(),
        dependencies=dependencies.split(),
    )


define(
    "text", "Normalized document text", TEXT, "PyMuPDF:PDF olefile:DOC"
)
define(
    "text-similar",
    "Document word-token overlap",
    TEXT,
    "PyMuPDF:PDF olefile:DOC",
)
define("structured", "Parsed structured data", "json yaml yml xml", "PyYAML:YAML")
for variant in ("values", "formulas", "structure", "style"):
    exts = (
        TABLE
        if variant in ("values", "structure")
        else ("xlsx ods csv tsv" if variant == "formulas" else "xlsx xls ods")
    )
    define(
        "table-" + variant,
        "Spreadsheet " + variant,
        exts,
        "xlrd:XLS" if "xls" in exts.split() else "",
    )
define("slides-text", "Ordered slide text", "pptx odp ppt", "olefile:PPT")
define(
    "pages-visual",
    "Ordered page appearance",
    "pdf cbz cbr " + OFFICE,
    "Pillow PyMuPDF:PDF libarchive:CBR sandboxed-LibreOffice:Office",
)
define("book-text", "Book reading-order text", "epub fb2")
for mode in ("text", "timing", "style"):
    define(
        "subtitles-" + mode,
        "Subtitle " + mode,
        "ass ssa" if mode == "style" else "srt vtt ass ssa",
    )
for mode in ("items", "order"):
    define("playlist-" + mode, "Playlist " + mode, "m3u m3u8 pls xspf")
for mode in ("tree", "content"):
    define(
        "archive-" + mode, "Archive " + mode, ARCH, "libarchive:7z/RAR zstandard:ZST"
    )
define("midi-notes", "MIDI pitches, instruments and rhythm", "mid midi")
define("musicxml-notes", "MusicXML score notes", "musicxml xml mxl")
for mode in ("body", "attachments"):
    define("email-" + mode, "Email " + mode, "eml mbox")
for mode in ("glyphs", "metadata"):
    define("font-" + mode, "Font " + mode, FONT, "fontTools brotli:WOFF2")
define(
    "mesh-geometry", "Mesh triangle geometry", MESH, "trimesh:PLY/glTF numpy:PLY/glTF"
)
define(
    "mesh-materials",
    "Embedded mesh materials or color assignments",
    "ply gltf glb",
    "Pillow:glTF trimesh:PLY",
)
define("mesh-textures", "Embedded mesh texture pixels", "gltf glb", "Pillow")
define("geo-route", "Ordered WGS84 coordinates", "gpx kml geojson")
for mode in ("schema", "data"):
    define("sqlite-" + mode, "SQLite " + mode, "db sqlite sqlite3 db3")
define(
    "disk-tree", "ISO 9660 or FAT file manifest and content", "iso img", "libarchive"
)
define("svg-structure", "SVG element and attribute structure", "svg")


def methods():
    return list(CATALOG.values())


def require(module, package=None):
    try:
        return importlib.import_module(module)
    except ImportError as exc:
        raise ValueError(
            f"Missing local dependency {package or module}: {exc}"
        ) from exc


def norm(text):
    return " ".join(unicodedata.normalize("NFC", text).split())


def binary_json(value):
    return json.dumps(
        value,
        sort_keys=True,
        separators=(",", ":"),
        ensure_ascii=False,
        allow_nan=False,
    ).encode()


def digest(data):
    return hashlib.sha256(data).hexdigest()


def exact(method, value):
    if (
        value is None
        or value == ""
        or isinstance(value, (bytes, list, dict, tuple))
        and not value
    ):
        raise ValueError("No comparable content")
    raw = (
        value.encode()
        if method in ("text", "text-similar", "slides-text", "book-text")
        else binary_json(value)
    )
    return dict(
        key=digest(raw),
        representation=method,
        data={"kind": "canonical"},
        description=CATALOG[method]["label"],
    )


def bounded(stream, limit):
    data = stream.read(limit + 1)
    if len(data) > limit:
        raise ValueError("Input or decoded member exceeds byte limit")
    return data


def decode(data):
    if data.startswith((b"\xff\xfe", b"\xfe\xff")):
        value = data.decode("utf-16")
    else:
        value = data.decode("utf-8-sig")
    if re.search(r"[\x00-\x08\x0e-\x1f]", value):
        raise ValueError("Unexpected binary or control bytes in text")
    return value


class SafeTree(ET.TreeBuilder):
    def __init__(self):
        super().__init__()
        self.depth = 0
        self.count = 0

    def start(self, name, attrs):
        self.depth += 1
        self.count += 1
        if self.depth > 128 or self.count > 500000:
            raise ValueError("XML element or nesting limit exceeded")
        return super().start(name, attrs)

    def end(self, name):
        self.depth -= 1
        return super().end(name)

    def doctype(self, name, pubid, system):
        raise ValueError("XML document type declarations are unsupported")


def xml(data):
    return ET.fromstring(data, parser=ET.XMLParser(target=SafeTree()))


def tag(node):
    return node.tag.rsplit("}", 1)[-1]


def nodes(node, name):
    return (n for n in node.iter() if tag(n) == name)


def attr(node, name, default=None):
    return next(
        (v for k, v in node.attrib.items() if k.rsplit("}", 1)[-1] == name), default
    )


def child_text(node, name, default=None):
    return next((n.text for n in node if tag(n) == name), default)


def xml_value(n):
    return [
        n.tag,
        sorted(n.attrib.items()),
        (n.text or "") if (n.text or "").strip() else "",
        [[xml_value(c), (c.tail or "") if (c.tail or "").strip() else ""] for c in n],
    ]


class HtmlText(HTMLParser):
    blocks = set(
        "p div h1 h2 h3 h4 h5 h6 li br tr td th section article pre blockquote".split()
    )

    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.parts = []
        self.hidden = 0

    def handle_starttag(self, name, attrs):
        if name in ("script", "style", "head"):
            self.hidden += 1
        if name in self.blocks:
            self.parts.append(" ")

    def handle_endtag(self, name):
        if name in ("script", "style", "head"):
            self.hidden = max(0, self.hidden - 1)
        if name in self.blocks:
            self.parts.append(" ")

    def handle_data(self, data):
        if not self.hidden:
            self.parts.append(data)


def html_text(value):
    parser = HtmlText()
    parser.feed(value)
    parser.close()
    return "".join(parser.parts)


def unique_object(pairs):
    result = {}
    for k, v in pairs:
        if k in result:
            raise ValueError("Duplicate object key")
        result[k] = v
    return result


def load_json(data):
    return json.loads(
        data,
        object_pairs_hook=unique_object,
        parse_constant=lambda x: invalid("Nonfinite JSON value"),
    )


def invalid(message):
    raise ValueError(message)


def safe_name(name):
    name = name.replace("\\", "/").rstrip("/")
    if (
        not name
        or name.startswith("/")
        or any(p in ("", ".", "..") or ":" in p or "\0" in p for p in name.split("/"))
    ):
        raise ValueError("Unsafe archive member path")
    return name


class Budget:
    def __init__(self):
        self.count = 0
        self.total = 0

    def claim(self, size):
        self.count += 1
        self.total += size
        if (
            not 0 <= size <= MAX_MEMBER
            or self.total > MAX_TOTAL
            or self.count > MAX_MEMBERS
        ):
            raise ValueError("Archive member, byte or count limit exceeded")


def insert_entry(entries, name, data):
    if name in entries:
        raise ValueError("Duplicate archive path")
    entries[name] = data


def zip_entries(data, budget):
    # Inspect central records before ZipFile materializes one object per member.
    end = data.rfind(b"PK\x05\x06", max(0, len(data) - 65557))
    if end < 0 or end + 22 > len(data):
        raise ValueError("Missing ZIP directory")
    disk, directory_disk, on_disk, count, size, offset, comment = struct.unpack_from(
        "<4H2IH", data, end + 4
    )
    if (
        disk
        or directory_disk
        or on_disk != count
        or count == 65535
        or offset == 0xFFFFFFFF
    ):
        raise ValueError("Multi-volume and ZIP64 directories unsupported")
    if (
        count > MAX_MEMBERS - budget.count
        or size > 8 * MIB
        or end + 22 + comment != len(data)
    ):
        raise ValueError("Invalid or over-limit ZIP directory")
    pos = end - size
    if pos < 0:
        raise ValueError("Invalid ZIP directory size")
    for _ in range(count):
        if pos + 46 > end or data[pos : pos + 4] != b"PK\x01\x02":
            raise ValueError("Invalid ZIP central record")
        pos += 46 + sum(struct.unpack_from("<3H", data, pos + 28))
    if pos != end:
        raise ValueError("ZIP entry count disagrees with directory")
    entries = {}
    with zipfile.ZipFile(io.BytesIO(data)) as az:
        if len(az.infolist()) > MAX_MEMBERS:
            raise ValueError("Too many ZIP members")
        for info in az.infolist():
            name = safe_name(info.orig_filename)
            mode = stat.S_IFMT(info.external_attr >> 16)
            if info.flag_bits & 1 or mode not in (0, stat.S_IFREG, stat.S_IFDIR):
                raise ValueError("Encrypted, linked or special ZIP entry")
            budget.claim(info.file_size)
            with az.open(info) as stream:
                payload = bounded(stream, info.file_size)
            if len(payload) != info.file_size:
                raise ValueError("Truncated ZIP member")
            insert_entry(entries, name, None if info.is_dir() else payload)
    return entries


def document_package(data):
    entries = zip_entries(data, Budget())
    if "META-INF/encryption.xml" in entries or "EncryptedPackage" in entries:
        raise ValueError("Encrypted document package unsupported")
    manifest = entries.get("META-INF/manifest.xml")
    if manifest and any(tag(n) == "encryption-data" for n in xml(manifest).iter()):
        raise ValueError("Encrypted ODF document unsupported")
    return entries


def tar_entries(data, budget):
    entries = {}
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:") as az:
        for item in az:
            if item.name in (".", "./") and item.isdir():
                continue
            name = safe_name(item.name.removeprefix("./"))
            if not (item.isreg() or item.isdir()) or item.sparse:
                raise ValueError("Linked, sparse or special TAR member")
            budget.claim(item.size)
            payload = None
            if item.isreg():
                with az.extractfile(item) as stream:
                    payload = bounded(stream, item.size)
                if len(payload) != item.size:
                    raise ValueError("Truncated TAR member")
            insert_entry(entries, name, payload)
    return entries


def native_entries(data, fmt, budget):
    """Call only entry metadata and streaming readers; allowlist one archive format."""
    ptr, cint, size, i64 = C.c_void_p, C.c_int, C.c_size_t, C.c_int64
    if os.name == "nt":
        dll = C.CDLL("archiveint.dll", winmode=0x800)  # LOAD_LIBRARY_SEARCH_SYSTEM32
    else:
        path = ctypes.util.find_library("archive")
        if not path:
            raise ValueError("Missing local dependency libarchive")
        dll = C.CDLL(path)

    def bind(name, result, *args):
        fn = getattr(dll, "archive_" + name)
        fn.restype, fn.argtypes = result, list(args)
        return fn

    create = bind("read_new", ptr)
    close = bind("read_free", cint, ptr)
    open_mem = bind("read_open_memory", cint, ptr, ptr, size)
    header = bind("read_next_header", cint, ptr, C.POINTER(ptr))
    pathname = bind("entry_pathname_utf8", C.c_char_p, ptr)
    filetype = bind("entry_filetype", C.c_uint, ptr)
    encrypted = bind("entry_is_encrypted", cint, ptr)
    symlink = bind("entry_symlink", C.c_char_p, ptr)
    hardlink = bind("entry_hardlink", C.c_char_p, ptr)
    entry_size = bind("entry_size", i64, ptr)
    read = bind("read_data", C.c_ssize_t, ptr, ptr, size)
    error = bind("error_string", C.c_char_p, ptr)
    archive = create()
    if not archive:
        raise ValueError("Cannot initialize libarchive")

    def check(status):
        if status < 0:
            raise ValueError(
                (error(archive) or b"libarchive decoding error").decode(
                    errors="replace"
                )
            )

    entries = {}
    try:
        for kind in {"7z": ["7zip"], "rar": ["rar", "rar5"], "iso": ["iso9660"]}[fmt]:
            check(bind("read_support_format_" + kind, cint, ptr)(archive))
        check(open_mem(archive, data, len(data)))
        entry, buf = ptr(), C.create_string_buffer(65536)
        while True:
            status = header(archive, C.byref(entry))
            if status == 1:
                break
            check(status)
            name = pathname(entry)
            if not name:
                raise ValueError("Undecodable archive member name")
            is_dir = filetype(entry) == stat.S_IFDIR
            if name in (b".", b"./") and is_dir:
                continue
            name = safe_name(name.decode().removeprefix("./"))
            if (
                encrypted(entry)
                or symlink(entry) is not None
                or hardlink(entry) is not None
                or filetype(entry) not in (stat.S_IFDIR, stat.S_IFREG)
            ):
                raise ValueError("Encrypted, linked or special member")
            length = entry_size(entry)
            budget.claim(0 if is_dir else length)
            payload = bytearray()
            if not is_dir:
                while True:
                    n = read(archive, buf, len(buf))
                    check(n)
                    if n == 0:
                        break
                    if len(payload) + n > length:
                        raise ValueError("Unexpected member length")
                    payload.extend(buf.raw[:n])
                if len(payload) != length:
                    raise ValueError("Truncated archive member")
            insert_entry(entries, name, None if is_dir else bytes(payload))
    finally:
        close(archive)
    return entries


def decompress(data, ext, limit):
    source = io.BytesIO(data)
    if ext in ("gz", "tgz"):
        stream = gzip.GzipFile(fileobj=source)
    elif ext in ("bz2", "tbz", "tbz2"):
        stream = bz2.BZ2File(source)
    elif ext in ("xz", "txz"):
        stream = lzma.LZMAFile(source)
    else:
        stream = (
            require("zstandard")
            .ZstdDecompressor(max_window_size=128 * 1024)
            .stream_reader(source, read_across_frames=True)
        )
    with stream:
        return bounded(stream, limit)


def fat_entries(data, budget):
    """Read unpartitioned FAT12/16/32. Reject cross-linked chains and ambiguous names."""
    if len(data) < 512 or data[510:512] != b"\x55\xaa":
        raise ValueError("Missing FAT boot signature")
    sector, spc, reserved, fats, root_count, small_sectors, media, fat16 = (
        struct.unpack_from("<HBHBHHBH", data, 11)
    )
    sectors = small_sectors or struct.unpack_from("<I", data, 32)[0]
    fat_length = fat16 or struct.unpack_from("<I", data, 36)[0]
    if (
        sector not in (512, 1024, 2048, 4096)
        or spc not in (1, 2, 4, 8, 16, 32, 64, 128)
        or not reserved
        or fats not in (1, 2)
        or not fat_length
    ):
        raise ValueError("Unsupported FAT geometry")
    root_sectors = (root_count * 32 + sector - 1) // sector
    first_data = reserved + fats * fat_length + root_sectors
    clusters = (sectors - first_data) // spc
    if sectors * sector > len(data) or clusters < 1:
        raise ValueError("Truncated FAT volume")
    bits = 12 if clusters < 4085 else (16 if clusters < 65525 else 32)
    if bits == 32 and (root_count or fat16):
        raise ValueError("Invalid FAT32 header")
    if bits != 32 and (not root_count or not fat16):
        raise ValueError("Invalid FAT12/16 header")
    fat = data[reserved * sector : (reserved + fat_length) * sector]
    if (clusters + 2) * bits > len(fat) * 8 or fat[0] != media:
        raise ValueError("Invalid allocation table")
    if (
        fats == 2
        and fat
        != data[(reserved + fat_length) * sector : (reserved + 2 * fat_length) * sector]
    ):
        raise ValueError("Divergent FAT copies")
    used = set()
    out = {}

    def chain(first, length=None):
        if length == 0 and first == 0:
            return b""
        parts = []
        cluster = first
        while True:
            if not 2 <= cluster <= clusters + 1 or cluster in used:
                raise ValueError("Invalid or cross-linked FAT cluster")
            used.add(cluster)
            offset = (first_data + (cluster - 2) * spc) * sector
            parts.append(data[offset : offset + spc * sector])
            if len(parts) * spc * sector > MAX_MEMBER + spc * sector:
                raise ValueError("FAT chain limit exceeded")
            i = cluster * bits // 8
            value = int.from_bytes(fat[i : i + (4 if bits == 32 else 2)], "little")
            if bits == 12 and cluster % 2:
                value >>= 4
            value &= (1 << (28 if bits == 32 else bits)) - 1
            if value >= (1 << (28 if bits == 32 else bits)) - 8:
                break
            cluster = value
        result = b"".join(parts)
        if length is None:
            return result
        if not len(result) - spc * sector < length <= len(result):
            raise ValueError("Inconsistent FAT file length")
        return result[:length]

    def directory(buf, prefix, depth):
        if depth > 32:
            raise ValueError("FAT directory depth exceeded")
        lfn = []
        for pos in range(0, len(buf), 32):
            d = buf[pos : pos + 32]
            if len(d) != 32:
                raise ValueError("Truncated FAT directory")
            if d[0] == 0:
                break
            if d[0] == 0xE5:
                lfn.clear()
                continue
            flags = d[11]
            if flags == 15:
                lfn.append(d)
                if len(lfn) > 20:
                    raise ValueError("Invalid FAT long filename")
                continue
            if flags & 8:
                lfn.clear()
                continue
            short = d[:11]
            if short.startswith(b"\x05"):
                short = b"\xe5" + short[1:]
            stem = short[:8].decode("cp437").rstrip()
            suffix = short[8:].decode("cp437").rstrip()
            if d[12] & 8:
                stem = stem.lower()
            if d[12] & 16:
                suffix = suffix.lower()
            name = stem + ("." + suffix if suffix else "")
            if lfn:
                checksum = 0
                for byte in d[:11]:
                    checksum = ((checksum >> 1) + ((checksum & 1) << 7) + byte) & 255
                if not lfn[0][0] & 64 or any(
                    (entry[0] & 31) != len(lfn) - idx or entry[13] != checksum
                    for idx, entry in enumerate(lfn)
                ):
                    raise ValueError("Invalid FAT long filename sequence")
                raw = b"".join(e[1:11] + e[14:26] + e[28:32] for e in reversed(lfn))
                name = raw.decode("utf-16-le").split("\x00")[0].rstrip("\uffff")
                lfn.clear()
            if name in (".", ".."):
                continue
            if "/" in name or "\\" in name:
                raise ValueError("Invalid FAT filename")
            path = safe_name(prefix + name)
            first = struct.unpack_from("<H", d, 26)[0]
            if bits == 32:
                first |= struct.unpack_from("<H", d, 20)[0] << 16
            sz = struct.unpack_from("<I", d, 28)[0]
            budget.claim(sz)
            if flags & 16:
                insert_entry(out, path, None)
                directory(chain(first), path + "/", depth + 1)
            else:
                insert_entry(out, path, chain(first, sz))

    if bits == 32:
        root = chain(struct.unpack_from("<I", data, 44)[0])
    else:
        start = (reserved + fats * fat_length) * sector
        root = data[start : start + root_count * 32]
    directory(root, "", 0)
    return out


def archive_manifest(name, data, method, budget, depth=0):
    if depth > 3:
        raise ValueError("Archive nesting exceeds three levels")
    ext = name.rsplit(".", 1)[-1].lower()
    if ext in ("gz", "bz2", "xz", "zst", "txz", "tgz", "tbz", "tbz2"):
        is_tar = ext in ("txz", "tgz", "tbz", "tbz2") or name.lower().endswith(
            ".tar." + ext
        )
        decoded = decompress(
            data, ext, MAX_TOTAL - budget.total if is_tar else MAX_MEMBER
        )
        if is_tar:
            entries = tar_entries(decoded, budget)
        else:
            budget.claim(len(decoded))
            if not decoded:
                raise ValueError("Empty compressed stream")
            if method == "archive-tree":
                raise ValueError("Single compressed stream has no file tree")
            return [["stream", digest(decoded)]]
    elif ext == "tar":
        entries = tar_entries(data, budget)
    elif (
        ext == "img" and data[510:512] == b"\x55\xaa" and data[32769:32774] != b"CD001"
    ):
        entries = fat_entries(data, budget)
    elif ext in ("7z", "rar", "iso", "img"):
        entries = native_entries(data, "iso" if ext in ("iso", "img") else ext, budget)
    else:
        entries = zip_entries(data, budget)
    listing = {}
    for path, payload in entries.items():
        for ancestor in PurePosixPath(path).parents:
            if str(ancestor) != ".":
                if entries.get(str(ancestor)) is not None:
                    raise ValueError("File/directory name collision")
                listing[str(ancestor)] = ["directory"]
        if payload is None:
            listing[path] = ["directory"]
        elif method in ("archive-tree", "disk-tree", "archive-content"):
            suffix = path.rsplit(".", 1)[-1].lower()
            if method != "disk-tree" and suffix in ARCH.split():
                nested = archive_manifest(path, payload, method, budget, depth + 1)
                if not nested:
                    raise ValueError("Empty nested archive")
                listing[path] = ["nested", nested]
            else:
                listing[path] = (
                    ["file"] if method == "archive-tree" else ["file", digest(payload)]
                )
    return sorted(listing.items())


def member(entries, name):
    data = entries.get(name)
    if data is None:
        raise ValueError(f"Missing package member {name}")
    return data


def resolve(base, target):
    if urlsplit(target).scheme or target.startswith(("/", "\\", "//")):
        raise ValueError("External package reference")
    return safe_name(
        posixpath.normpath(posixpath.join(posixpath.dirname(base), unquote(target)))
    )


def odtext(n):
    parts = [n.text or ""]
    for c in n:
        kind = tag(c)
        if kind == "s":
            count = int(attr(c, "c", 1))
            if not 1 <= count <= 10000:
                raise ValueError("ODF whitespace limit exceeded")
            parts.append(" " * count)
        elif kind in ("tab", "line-break"):
            parts.append(" ")
        else:
            parts.append(odtext(c))
        parts.append(c.tail or "")
    return "".join(parts)


def paragraphs(root):
    return " ".join(odtext(n) for n in root.iter() if tag(n) in ("p", "h"))


def office_text(data, ext):
    entries = document_package(data)
    if ext == "docx":
        doc = xml(member(entries, "word/document.xml"))
        return " ".join(
            "".join(
                (c.text or "") if tag(c) == "t" else " "
                for c in p.iter()
                if tag(c) in ("t", "tab", "br", "cr")
            )
            for p in nodes(doc, "p")
        )
    if ext in ("odp", "odt"):
        doc = xml(member(entries, "content.xml"))
        return paragraphs(doc)
    pres = xml(member(entries, "ppt/presentation.xml"))
    rels = xml(member(entries, "ppt/_rels/presentation.xml.rels"))
    targets = {
        n.get("Id"): n.get("Target")
        for n in nodes(rels, "Relationship")
        if n.get("TargetMode") != "External"
    }
    text = []
    for slide in nodes(pres, "sldId"):
        rid = slide.get(
            "{http://schemas.openxmlformats.org/officeDocument/2006/relationships}id"
        )
        if rid not in targets:
            raise ValueError("Missing slide relationship")
        root = xml(member(entries, resolve("ppt/presentation.xml", targets[rid])))
        text.extend(
            "".join(c.text or "" for c in nodes(p, "t")) for p in nodes(root, "p")
        )
    return " ".join(text)


def book_text(data, ext):
    if ext == "fb2":
        doc = xml(data)
        return " ".join(paragraphs(n) for n in nodes(doc, "body"))
    entries = document_package(data)
    container = xml(member(entries, "META-INF/container.xml"))
    path = safe_name(next(nodes(container, "rootfile")).get("full-path"))
    opf = xml(member(entries, path))
    items = {n.get("id"): n.get("href") for n in nodes(opf, "item")}
    return " ".join(
        html_text(decode(member(entries, resolve(path, items[n.get("idref")]))))
        for n in nodes(opf, "itemref")
    )


def rtf_text(data):
    source = data.decode("latin1")
    if not source.startswith(r"{\rtf"):
        raise ValueError("Invalid RTF")
    token = re.compile(
        r"\\([a-zA-Z]+)(-?\d+)? ?|\\'([0-9a-fA-F]{2})|\\(.)|([{}])|([^\\{}\r\n]+)"
    )
    stack, parts = [], []
    hidden, uc, remaining, encoding = False, 1, 0, "cp1252"
    excluded = set(
        "fonttbl colortbl stylesheet info pict object header footer fldinst datastore listtable listoverridetable xmlnstbl generator filetbl".split()
    )
    for match in token.finditer(source):
        word, arg, hx, symbol, brace, text = match.groups()
        if brace == "{":
            stack.append((hidden, uc, encoding))
        elif brace == "}":
            if not stack:
                raise ValueError("Unbalanced RTF")
            hidden, uc, encoding = stack.pop()
        elif word in excluded or symbol == "*":
            hidden = True
        elif word == "bin":
            raise ValueError("RTF binary objects unsupported")
        elif word == "ansicpg":
            encoding = "cp" + str(int(arg))
        elif word == "uc":
            uc = int(arg)
            if not 0 <= uc <= 16:
                raise ValueError("Invalid RTF unicode fallback count")
        elif hidden:
            continue
        elif word == "u":
            parts.append(chr(int(arg) & 65535))
            remaining = uc
        elif word in ("par", "line", "tab", "cell"):
            parts.append(" ")
        else:
            value = (
                bytes.fromhex(hx).decode(encoding)
                if hx
                else (
                    text.encode("latin1").decode(encoding)
                    if text
                    else {"~": " ", "\\": "\\", "{": "{", "}": "}"}.get(symbol, "")
                )
            )
            if value:
                skip = min(remaining, len(value))
                remaining -= skip
                parts.append(value[skip:])
    if stack:
        raise ValueError("Unbalanced RTF")
    return "".join(parts).encode("utf-16", "surrogatepass").decode("utf-16")


def validate_office_conversion(data, ext):
    active = {
        "basic",
        "scripts",
        "macros",
        "vba",
        "activex",
        "embeddings",
        "objectpool",
        "_vba_project_cur",
    }
    if ext in ("doc", "ppt"):
        olefile = require("olefile")
        with olefile.OleFileIO(
            io.BytesIO(data), raise_defects=olefile.DEFECT_INCORRECT
        ) as ole:
            budget = Budget()
            for path in ole.listdir(streams=True, storages=True):
                names = {n.casefold().lstrip(chr(1)) for n in path}
                if names & active or names & {
                    "ole10native",
                    "encryptedpackage",
                    "encryptioninfo",
                    "encryptedsummary",
                    "_vba_project",
                    "projectwm",
                }:
                    raise ValueError("Active content or encrypted OLE document")
                if ole.get_type(path) == olefile.STGTY_STREAM:
                    budget.claim(ole.get_size(path))
                else:
                    budget.claim(0)
            if ext == "doc":
                with ole.openstream("WordDocument") as stream:
                    header = stream.read(32)
                if (
                    len(header) < 32
                    or header[:2] != bytes.fromhex("eca5")
                    or int.from_bytes(header[2:4], "little") < 0xC1
                    or int.from_bytes(header[10:12], "little") & 0x8100
                ):
                    raise ValueError("Unsupported or encrypted binary Word document")
            else:
                with ole.openstream("Current User") as stream:
                    header = stream.read(24)
                if (
                    len(header) < 24
                    or int.from_bytes(header[12:16], "little") != 0xE391C05F
                ):
                    raise ValueError("Unsupported or encrypted binary presentation")
        return
    entries = document_package(data)
    for name, payload in entries.items():
        pieces = name.casefold().split("/")
        if set(pieces) & active or any(
            p.startswith(("vbaproject", "vbadata", "oleobject")) for p in pieces
        ):
            raise ValueError("Active content in Office document")
        if payload is None:
            continue
        suffix = Path(name).suffix.lower()
        if suffix in (".bin", ".exe", ".dll", ".js", ".vbs", ".class", ".jar"):
            raise ValueError(
                "Active content or embedded binary object in Office document"
            )
        if suffix not in (".xml", ".rels", ".svg"):
            continue
        for node in xml(payload).iter():
            if tag(node).casefold() in (
                "scripts",
                "script",
                "event-listener",
                "event-listeners",
                "oleobject",
                "object",
                "object-ole",
                "applet",
                "plugin",
            ):
                # Many text documents include an empty office:scripts placeholder.
                if (
                    tag(node).casefold() == "scripts"
                    and not len(node)
                    and not (node.text or "").strip()
                ):
                    continue
                raise ValueError("Active content in Office markup")
            if node.get("TargetMode", "").casefold() == "external":
                raise ValueError(
                    "External Office relationship unsupported for rendering"
                )
            for k, v in node.attrib.items():
                if k.rsplit("}", 1)[-1].casefold() == "href" and (
                    v.startswith(("/", "\\\\")) or urlsplit(v).scheme
                ):
                    raise ValueError(
                        "External Office reference unsupported for rendering"
                    )


def sandboxed_office(data, ext, target):
    """Restrict conversion to a private filesystem, unshared network and fresh profile."""
    validate_office_conversion(data, ext)
    if (
        sys.platform != "linux"
        or not shutil.which("bwrap")
        or not shutil.which("libreoffice")
    ):
        raise ValueError(
            "Office rendering/legacy conversion requires Linux bubblewrap and LibreOffice"
        )
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        source = tmp / ("input." + ext)
        source.write_bytes(data)
        out = tmp / "out"
        out.mkdir()
        cmd = [
            shutil.which("bwrap"),
            "--die-with-parent",
            "--unshare-all",
            "--new-session",
            "--clearenv",
            "--setenv",
            "HOME",
            "/tmp",
            "--setenv",
            "PATH",
            "/usr/bin:/bin",
            "--setenv",
            "LANG",
            "C.UTF-8",
            "--ro-bind",
            "/usr",
            "/usr",
            "--tmpfs",
            "/tmp",
            "--dev",
            "/dev",
            "--proc",
            "/proc",
        ]
        for name in ("bin", "lib", "lib64", "etc/fonts", "etc/ld.so.cache"):
            if Path("/" + name).exists():
                cmd.extend(["--ro-bind", "/" + name, "/" + name])
        cmd.extend(
            [
                "--ro-bind",
                str(source),
                "/" + source.name,
                "--bind",
                str(out),
                "/out",
                shutil.which("libreoffice"),
                "-env:UserInstallation=file:///tmp/profile",
                "--headless",
                "--nologo",
                "--norestore",
                "--convert-to",
                target,
                "--outdir",
                "/out",
                "/" + source.name,
            ]
        )
        subprocess.run(
            cmd,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            timeout=28,
            check=True,
        )
        with (out / ("input." + target)).open("rb") as f:
            return bounded(f, MAX_INPUT)


def pdf_document(data):
    fitz = require("pymupdf", "PyMuPDF")
    doc = fitz.open(stream=data, filetype="pdf")
    if doc.needs_pass or doc.is_repaired or not 0 < len(doc) <= 2000:
        doc.close()
        raise ValueError("Encrypted, repaired, empty or over-limit PDF")
    return doc


def dhash(image):
    img = image.convert("L").resize((9, 8), require("PIL.Image").Resampling.LANCZOS)
    values = img.tobytes()
    return sum(
        (values[i] > values[i + 1]) << (y * 8 + x)
        for y in range(8)
        for x in range(8)
        for i in (y * 9 + x,)
    )


def page_hashes(data, ext):
    Image = require("PIL.Image", "Pillow")
    hashes = []
    if ext in ("cbz", "cbr"):
        entries = (
            zip_entries(data, Budget())
            if ext == "cbz"
            else native_entries(data, "rar", Budget())
        )

        def order(path):
            return [
                (int(s) if s.isdigit() else s.casefold(), s)
                for s in re.split(r"(\d+)", path)
            ]

        for path in sorted(entries, key=order):
            if entries[path] is None or Path(path).suffix.lower() not in (
                ".png",
                ".jpg",
                ".jpeg",
                ".gif",
                ".webp",
                ".bmp",
                ".tif",
                ".tiff",
            ):
                continue
            if len(hashes) >= 256:
                raise ValueError("Page count limit exceeded")
            with Image.open(io.BytesIO(entries[path])) as image:
                if (
                    image.width * image.height > 20_000_000
                    or getattr(image, "n_frames", 1) != 1
                ):
                    raise ValueError("Oversized or animated comic page")
                hashes.append(dhash(require("PIL.ImageOps").exif_transpose(image)))
    else:
        if ext != "pdf":
            data = sandboxed_office(data, ext, "pdf")
        with pdf_document(data) as doc:
            if len(doc) > 256:
                raise ValueError("Page count limit exceeded")
            for page in doc:
                dim = max(page.rect.width, page.rect.height)
                if not math.isfinite(dim) or dim <= 0:
                    raise ValueError("Invalid page dimensions")
                fitz = require("pymupdf")
                pix = page.get_pixmap(
                    matrix=fitz.Matrix(512 / dim, 512 / dim),
                    colorspace=fitz.csGRAY,
                    alpha=False,
                )
                hashes.append(
                    dhash(Image.frombytes("L", (pix.width, pix.height), pix.samples))
                )
    if not hashes or all(v in (0, 2**64 - 1) for v in hashes):
        raise ValueError("Insufficient page detail")
    return dict(
        key=None,
        representation="pages-visual",
        data={"kind": "sequence", "hashes": hashes},
        description=f"{len(hashes)} ordered page dHashes",
    )


def sheet_coordinate(address):
    m = re.fullmatch(r"([A-Z]{1,3})([1-9]\d{0,6})", address)
    if not m:
        raise ValueError("Invalid spreadsheet cell address")
    column = 0
    for c in m[1]:
        column = 26 * column + ord(c) - 64
    return int(m[2]), column


def typed_number(value):
    if value is None:
        raise ValueError("Missing numeric spreadsheet value")
    f = float(value)
    if not math.isfinite(f):
        raise ValueError("Nonfinite spreadsheet value")
    return int(f) if f.is_integer() else f


def xlsx_sheets(data, method):
    entries = document_package(data)
    wbpath = "xl/workbook.xml"
    workbook = xml(member(entries, wbpath))
    rels = xml(member(entries, "xl/_rels/workbook.xml.rels"))
    targets = {}
    for r in nodes(rels, "Relationship"):
        if r.get("TargetMode") == "External":
            continue
        target = r.get("Target", "")
        targets[r.get("Id")] = (
            safe_name(target.lstrip("/"))
            if target.startswith("/")
            else resolve(wbpath, target)
        )
    shared = []
    if "xl/sharedStrings.xml" in entries:
        shared = [
            "".join(n.text or "" for n in nodes(si, "t"))
            for si in nodes(xml(entries["xl/sharedStrings.xml"]), "si")
        ]
    styles = None
    if method == "table-style" and "xl/styles.xml" in entries:
        styles = xml_value(xml(entries["xl/styles.xml"]))
    result = []
    count = 0
    for s in nodes(workbook, "sheet"):
        rid = next((v for k, v in s.attrib.items() if k.endswith("}id")), None)
        sheet = xml(member(entries, targets[rid]))
        cells = []
        for c in nodes(sheet, "c"):
            count += 1
            if count > MAX_CELLS:
                raise ValueError("Spreadsheet cell limit exceeded")
            rc = sheet_coordinate(c.get("r", ""))
            f = next((n for n in c if tag(n) == "f"), None)
            value = child_text(c, "v")
            typ = c.get("t", "n")
            if method == "table-formulas":
                if f is None:
                    continue
                if not f.text or f.get("t") in ("shared", "dataTable"):
                    raise ValueError("Unsupported shared/data-table formula")
                value = ["=" + f.text, sorted(f.attrib.items())]
            elif method == "table-style":
                if not c.get("s"):
                    continue
                value = c.get("s")
            elif method == "table-values":
                if f is not None and value is None:
                    raise ValueError("Formula has no cached value")
                if typ == "inlineStr":
                    value = "".join(t.text or "" for t in nodes(c, "t"))
                elif value is None:
                    continue
                elif typ == "s":
                    value = (
                        shared[int(value)]
                        if 0 <= int(value) < len(shared)
                        else invalid("Invalid shared string")
                    )
                elif typ == "n":
                    value = typed_number(value)
                elif typ == "b":
                    value = {"1": True, "0": False}[value]
                elif typ not in ("str", "d", "e"):
                    raise ValueError("Unsupported XLSX cell type")
                if typ in ("d", "e"):
                    value = [typ, value]
            else:
                value = True
            if value == "":
                continue
            cells.append([*rc, value])
        cells.sort()
        if method == "table-structure":
            cells = [c[:2] for c in cells]
            merges = sorted(n.get("ref") for n in nodes(sheet, "mergeCell"))
            cells = [cells, merges] if cells or merges else []
        if method == "table-style":
            columns = [sorted(n.attrib.items()) for n in nodes(sheet, "col")]
            rows = []
            for n in nodes(sheet, "row"):
                properties = {
                    k: v for k, v in n.attrib.items() if k not in ("r", "spans")
                }
                if properties:
                    rows.append([n.get("r"), properties])
            if cells or columns or rows:
                cells = [styles, cells, columns, rows]
        result.append([s.get("name"), cells])
    return result


def ods_sheets(data, method):
    entries = document_package(data)
    doc = xml(member(entries, "content.xml"))
    result = []
    total = 0
    styles = (
        [xml_value(n) for n in doc if tag(n) == "automatic-styles"]
        if method == "table-style"
        else []
    )
    if method == "table-style" and "styles.xml" in entries:
        styles.append(xml_value(xml(entries["styles.xml"])))
    for sheet in nodes(doc, "table"):
        cells = []
        row = 1
        for tr in nodes(sheet, "table-row"):
            nr = int(attr(tr, "number-rows-repeated", 1))
            if not 1 <= nr <= 1048576:
                raise ValueError("Invalid ODS row repetition")
            col = 1
            for c in tr:
                if tag(c) not in ("table-cell", "covered-table-cell"):
                    continue
                nc = int(attr(c, "number-columns-repeated", 1))
                if not 1 <= nc <= 16384:
                    raise ValueError("Invalid ODS column repetition")
                typ = attr(c, "value-type")
                formula = attr(c, "formula")
                if method == "table-structure":
                    value = (
                        [
                            attr(c, "number-rows-spanned", "1"),
                            attr(c, "number-columns-spanned", "1"),
                        ]
                        if typ or formula or tag(c) == "covered-table-cell"
                        else None
                    )
                elif method == "table-formulas":
                    value = formula
                elif method == "table-style":
                    value = attr(c, "style-name")
                elif typ in ("float", "percentage", "currency"):
                    value = typed_number(attr(c, "value"))
                elif typ == "boolean":
                    value = {"true": True, "false": False}[attr(c, "boolean-value")]
                elif typ in ("date", "time"):
                    value = [typ, attr(c, typ + "-value")]
                elif typ == "string":
                    value = attr(c, "string-value", paragraphs(c))
                elif formula:
                    raise ValueError("Formula has no cached value")
                elif typ not in (None, "void"):
                    raise ValueError("Unsupported ODS cell type")
                else:
                    value = None
                if value is not None and value != "":
                    total += nr * nc
                    if total > MAX_CELLS:
                        raise ValueError("Spreadsheet cell limit exceeded")
                    cells.extend(
                        [r, k, value]
                        for r in range(row, row + nr)
                        for k in range(col, col + nc)
                    )
                col += nc
            row += nr
        cells.sort()
        if method == "table-style" and cells:
            cells = [styles, cells]
        result.append([attr(sheet, "name"), cells])
    return result


def xls_sheets(data, method):
    xlrd = require("xlrd")
    book = xlrd.open_workbook(
        file_contents=data, formatting_info=method == "table-style", on_demand=True
    )
    result = []
    total = 0
    try:
        for sheet in book.sheets():
            cells = []
            total += sheet.nrows * sheet.ncols
            if total > MAX_CELLS:
                raise ValueError("Spreadsheet cell limit exceeded")
            for row in range(sheet.nrows):
                for col in range(sheet.row_len(row)):
                    cell = sheet.cell(row, col)
                    if cell.ctype == xlrd.XL_CELL_EMPTY:
                        continue
                    if method == "table-style":
                        xf = book.xf_list[sheet.cell_xf_index(row, col)]

                        def metadata(o):
                            if isinstance(o, (str, int, float, bool, type(None))):
                                return o
                            if isinstance(o, dict):
                                return {str(k): metadata(v) for k, v in o.items()}
                            if isinstance(o, (tuple, list)):
                                return [metadata(v) for v in o]
                            return {
                                k: metadata(v)
                                for k, v in vars(o).items()
                                if not k.startswith("_")
                            }

                        value = [
                            metadata(xf),
                            metadata(book.font_list[xf.font_index]),
                            metadata(book.format_map.get(xf.format_key)),
                        ]
                    elif method == "table-structure":
                        value = True
                    elif cell.ctype == xlrd.XL_CELL_DATE:
                        value = [
                            "date",
                            xlrd.xldate_as_datetime(
                                cell.value, book.datemode
                            ).isoformat(),
                        ]
                    elif cell.ctype == xlrd.XL_CELL_BOOLEAN:
                        value = bool(cell.value)
                    elif cell.ctype == xlrd.XL_CELL_ERROR:
                        value = ["error", cell.value]
                    elif cell.ctype == xlrd.XL_CELL_NUMBER:
                        value = typed_number(cell.value)
                    else:
                        value = cell.value
                    if value != "":
                        cells.append([row + 1, col + 1, value])
            result.append([sheet.name, cells])
    finally:
        book.release_resources()
    return result


def table(data, ext, method):
    if ext in ("csv", "tsv"):
        cells = []
        count = 0
        for row, items in enumerate(
            csv.reader(
                io.StringIO(decode(data), newline=""),
                delimiter="\t" if ext == "tsv" else ",",
                strict=True,
            ),
            1,
        ):
            count += len(items)
            if count > MAX_CELLS:
                raise ValueError("Spreadsheet cell limit exceeded")
            for col, value in enumerate(items, 1):
                if value and (method != "table-formulas" or value.startswith("=")):
                    cells.append(
                        [row, col, True if method == "table-structure" else value]
                    )
        result = [["", cells]]
    else:
        result = {"xlsx": xlsx_sheets, "ods": ods_sheets, "xls": xls_sheets}[ext](
            data, method
        )
    if not any(cells for _, cells in result):
        raise ValueError("No comparable spreadsheet cells for " + method)
    return result


def timestamp(text):
    parts = text.strip().replace(",", ".").split(":")
    if len(parts) == 2:
        parts.insert(0, "0")
    if len(parts) != 3:
        raise ValueError("Invalid subtitle timestamp")
    hours, minutes, seconds = int(parts[0]), int(parts[1]), Fraction(parts[2])
    if hours < 0 or not 0 <= minutes < 60 or not 0 <= seconds < 60:
        raise ValueError("Invalid subtitle timestamp")
    return int(1000 * (hours * 3600 + minutes * 60 + seconds))


def subtitles(data, ext, method):
    value = decode(data)
    output = []
    if ext in ("srt", "vtt"):
        for block in re.split(r"\n\s*\n", value.replace("\r\n", "\n").strip()):
            lines = block.splitlines()
            if ext == "vtt" and lines[0].startswith(
                ("WEBVTT", "NOTE", "STYLE", "REGION")
            ):
                continue
            i = 0 if "-->" in lines[0] else 1
            if i >= len(lines) or "-->" not in lines[i]:
                raise ValueError("Malformed subtitle cue")
            a, b = lines[i].split("-->", 1)
            times = [timestamp(a), timestamp(b.split()[0])]
            if times[1] < times[0]:
                raise ValueError("Reversed subtitle interval")
            text = norm(html_text(" ".join(lines[i + 1 :])))
            if method == "subtitles-timing" or text:
                output.append(times if method == "subtitles-timing" else text)
        return output
    section = ""
    fields = []
    for line in value.splitlines():
        line = line.strip()
        if line.startswith("["):
            section = line.lower()
            fields = []
        elif line.lower().startswith("format:"):
            fields = [s.strip().lower() for s in line.split(":", 1)[1].split(",")]
        elif (
            section in ("[v4+ styles]", "[v4 styles]")
            and method == "subtitles-style"
            and line.lower().startswith("style:")
        ):
            output.append(["definition", line.split(":", 1)[1].strip()])
        elif section == "[events]" and line.lower().startswith("dialogue:"):
            values = line.split(":", 1)[1].strip().split(",", len(fields) - 1)
            if not fields or len(values) != len(fields):
                raise ValueError("Missing ASS event field definition")
            ev = dict(zip(fields, values))
            if method == "subtitles-timing":
                times = [timestamp(ev["start"]), timestamp(ev["end"])]
                if times[1] < times[0]:
                    raise ValueError("Reversed subtitle interval")
                output.append(times)
            elif method == "subtitles-style":
                output.append(
                    ["event", ev.get("style"), re.findall(r"\{[^}]*\}", ev["text"])]
                )
            else:
                text = norm(
                    re.sub(r"\{[^}]*\}", "", ev["text"])
                    .replace(r"\N", " ")
                    .replace(r"\n", " ")
                    .replace(r"\h", " ")
                )
                if text:
                    output.append(text)
    return output


def playlist(data, ext, method):
    if ext == "xspf":
        items = [
            n.text.strip()
            for n in nodes(xml(data), "location")
            if n.text and n.text.strip()
        ]
    elif ext == "pls":
        ini = configparser.ConfigParser(interpolation=None)
        ini.read_string(decode(data))
        section = next((s for s in ini.sections() if s.lower() == "playlist"), None)
        if not section:
            raise ValueError("Missing PLS playlist section")
        tracks = sorted(
            (int(k[4:]), v.strip())
            for k, v in ini[section].items()
            if re.fullmatch(r"file\d+", k) and v.strip()
        )
        items = [v for i, v in tracks]
    else:
        items = [
            s.strip()
            for s in decode(data).splitlines()
            if s.strip() and not s.lstrip().startswith("#")
        ]
    return sorted(items) if method == "playlist-items" else items


def midi_notes(data):
    if len(data) < 14 or data[:4] != b"MThd":
        raise ValueError("Invalid MIDI header")
    size, form, tracks, division = struct.unpack_from(">IHHH", data, 4)
    if (
        size != 6
        or form not in (0, 1)
        or not tracks
        or not division
        or division & 0x8000
    ):
        raise ValueError("Unsupported MIDI format or SMPTE timebase")
    p = 14
    events = []
    for track in range(tracks):
        if data[p : p + 4] != b"MTrk":
            raise ValueError("Invalid MIDI track")
        length = struct.unpack_from(">I", data, p + 4)[0]
        buf = io.BytesIO(data[p + 8 : p + 8 + length])
        if buf.getbuffer().nbytes != length:
            raise ValueError("Truncated MIDI track")
        p += 8 + length

        def byte():
            v = buf.read(1)
            if not v:
                raise ValueError("Truncated MIDI event")
            return v[0]

        def vlq():
            value = 0
            for _ in range(4):
                b = byte()
                value = (value << 7) + (b & 127)
                if b < 128:
                    return value
            raise ValueError("Invalid MIDI variable-length integer")

        tick = 0
        running = None
        ended = False
        while buf.tell() < length:
            tick += vlq()
            status = byte()
            if status < 128:
                if running is None:
                    raise ValueError("Missing MIDI running status")
                buf.seek(-1, 1)
                status = running
            if status == 255 or status in (240, 247):
                running = None
                typ = byte() if status == 255 else None
                size = vlq()
                value = buf.read(size)
                if len(value) != size:
                    raise ValueError("Truncated MIDI meta event")
                if typ == 0x2F:
                    if size or buf.tell() != length:
                        raise ValueError("Invalid MIDI end of track")
                    ended = True
                if typ == 0x51:
                    if size != 3 or not int.from_bytes(value, "big"):
                        raise ValueError("Invalid MIDI tempo")
                    events.append((tick, "tempo", 0, int.from_bytes(value, "big"), 0))
                continue
            if not 128 <= status < 240:
                raise ValueError("Invalid MIDI status")
            running = status
            kind, ch = status >> 4, status & 15
            x = byte()
            y = 0 if kind in (12, 13) else byte()
            if x >= 128 or y >= 128:
                raise ValueError("Invalid MIDI channel data")
            what = {
                8: "off",
                9: "on" if y else "off",
                12: "program",
                11: "control",
            }.get(kind)
            if what:
                events.append((tick, what, ch, x, y))
            if len(events) > 500000:
                raise ValueError("MIDI event limit exceeded")
        if not ended:
            raise ValueError("MIDI track has no terminator")
    if p != len(data):
        raise ValueError("Trailing MIDI data")
    prog = [0] * 16
    bank = [[0, 0] for _ in range(16)]
    held = defaultdict(list)
    notes = []
    tempos = {0: 500000}
    for tick, kind, ch, x, y in sorted(events, key=lambda e: e[0]):
        if kind == "tempo":
            tempos[tick] = x
        elif kind == "program":
            prog[ch] = x
        elif kind == "control" and x in (0, 32):
            bank[ch][x == 32] = y
        elif kind == "on":
            held[ch, x].append((tick, [*bank[ch], prog[ch], ch == 9]))
        elif kind == "off":
            key = (ch, x)
            if not held[key]:
                raise ValueError("Unpaired MIDI note off")
            start, instr = held[key].pop(0)
            notes.append(
                [
                    str(Fraction(start, division)),
                    str(Fraction(tick - start, division)),
                    x,
                    instr,
                ]
            )
    if not notes or any(held.values()):
        raise ValueError("No complete MIDI score")
    return [
        sorted(notes),
        [[str(Fraction(t, division)), v] for t, v in sorted(tempos.items())],
    ]


def musicxml(data, ext):
    if ext == "mxl":
        entries = document_package(data)
        p = next(nodes(xml(member(entries, "META-INF/container.xml")), "rootfile")).get(
            "full-path"
        )
        data = member(entries, safe_name(p))
    doc = xml(data)
    if tag(doc) != "score-partwise":
        raise ValueError("Only partwise MusicXML supported")
    instruments = {}
    for part in nodes(doc, "score-part"):
        for instr in nodes(part, "score-instrument"):
            instruments[instr.get("id")] = child_text(instr, "instrument-name", "")
        for midi in nodes(part, "midi-instrument"):
            instruments[midi.get("id")] = [
                child_text(midi, "midi-bank"),
                child_text(midi, "midi-program"),
                child_text(midi, "midi-unpitched"),
            ]
    parts = []
    for part in (n for n in doc if tag(n) == "part"):
        division = 1
        measures = []
        for measure in nodes(part, "measure"):
            pos, last = Fraction(), Fraction()
            notes = []
            for n in measure:
                kind = tag(n)
                if kind == "attributes":
                    division = int(child_text(n, "divisions", division))
                    if division <= 0:
                        raise ValueError("Invalid MusicXML divisions")
                elif kind in ("backup", "forward"):
                    delta = Fraction(int(child_text(n, "duration")), division)
                    pos += delta if kind == "forward" else -delta
                elif kind == "note":
                    duration = Fraction(int(child_text(n, "duration", 0)), division)
                    pitch = next(
                        (c for c in n if tag(c) in ("rest", "pitch", "unpitched")), None
                    )
                    if pitch is None:
                        raise ValueError("Unsupported MusicXML note")
                    tone = [tag(pitch), [(tag(c), c.text) for c in pitch]]
                    chord = any(tag(c) == "chord" for c in n)
                    start = last if chord else pos
                    instr = [
                        instruments.get(attr(c, "id"), attr(c, "id"))
                        for c in n
                        if tag(c) == "instrument"
                    ]
                    notes.append(
                        [
                            str(start),
                            str(duration),
                            tone,
                            child_text(n, "voice", "1"),
                            child_text(n, "staff", "1"),
                            instr,
                            [attr(c, "type") for c in n if tag(c) == "tie"],
                        ]
                    )
                    if not chord:
                        last, pos = start, pos + duration
            measures.append(notes)
        if any(measures):
            parts.append(measures)
    if not parts:
        raise ValueError("No MusicXML notes")
    return [parts, sorted(instruments.values(), key=binary_json)]


def email_content(data, ext, method):
    if ext == "mbox":
        if not data.startswith(b"From "):
            raise ValueError("Missing mbox From separator")
        messages = re.split(rb"(?m)^From [^\r\n]+\r?\n", data)[1:]
    else:
        messages = [data]
    output = []
    for raw in messages:
        msg = email.message_from_bytes(raw, policy=email.policy.default)
        if not msg.keys():
            raise ValueError("No RFC message headers")
        if msg.defects:
            raise ValueError("Malformed email message")
        if method == "email-body":
            body = msg.get_body(preferencelist=("plain", "html"))
            value = ""
            if body:
                value = body.get_content(errors="strict")
                if body.defects:
                    raise ValueError("Invalid MIME body transfer encoding")
                if body.get_content_type() == "text/html":
                    value = html_text(value)
            value = norm(value)
        else:
            values = []

            def walk(part, depth=0):
                if depth > 16 or part.defects:
                    raise ValueError("Malformed or over-nested MIME")
                ct = part.get_content_type()
                if (
                    part.get_content_disposition() == "attachment"
                    or part.get_filename()
                    or (
                        not part.is_multipart()
                        and part.get_content_maintype() != "text"
                    )
                ):
                    if part.is_multipart():
                        raise ValueError("Nested multipart attachments unsupported")
                    b = part.get_payload(decode=True)
                    if b is None or part.defects:
                        raise ValueError("Invalid MIME attachment")
                    values.append([ct, digest(b)])
                elif part.is_multipart():
                    for child in part.iter_parts():
                        walk(child, depth + 1)

            walk(msg)
            value = sorted(values)
        output.append(value)
    if not any(output):
        raise ValueError("No comparable email body/attachments")
    return output


def font_content(data, method):
    tt = require("fontTools.ttLib", "fontTools")
    if data[:4] in (b"wOFF", b"wOF2") and (
        len(data) < 20 or struct.unpack_from(">I", data, 16)[0] > MAX_TOTAL
    ):
        raise ValueError("Over-limit webfont")
    with tt.TTFont(io.BytesIO(data), lazy=True) as f:
        if method == "font-metadata":
            return sorted(
                [n.nameID, n.platformID, n.platEncID, n.langID, n.toUnicode()]
                for n in f["name"].names
                if n.toUnicode().strip()
            )
        recording = require("fontTools.pens.recordingPen", "fontTools")
        glyphs = f.getGlyphSet()
        mapped = f.getBestCmap() or {}
        if not mapped or len(mapped) > 150000:
            raise ValueError("Empty/oversized font cmap")
        drawn = {}
        result = []
        for code, name in sorted(mapped.items()):
            if name not in drawn:
                pen = recording.DecomposingRecordingPen(glyphs)
                glyphs[name].draw(pen)
                drawn[name] = digest(binary_json([glyphs[name].width, pen.value]))
            result.append([code, drawn[name]])
        return [f["head"].unitsPerEm, result]


def geo(data, ext):
    coords = []
    sizes = []
    types = []

    def add(typ, points):
        if not points:
            raise ValueError("Empty geodata segment")
        if typ == "Point" and len(points) != 1:
            raise ValueError("Invalid WGS84 point")
        if typ == "LineString" and len(points) < 2:
            raise ValueError("Line requires at least two coordinates")
        if typ.startswith("Polygon") and (
            len(points) < 4 or points[0][:2] != points[-1][:2]
        ):
            raise ValueError("Invalid polygon ring")
        if len(coords) + len(points) > 18000:
            raise ValueError("Geodata coordinate limit exceeded")
        for p in points:
            lon, lat = map(float, p[:2])
            if not -180 <= lon <= 180 or not -90 <= lat <= 90:
                raise ValueError("Invalid WGS84 coordinate")
            coords.append([lon or 0.0, lat or 0.0])
        types.append(typ)
        sizes.append(len(points))

    def geometry(obj):
        if not isinstance(obj, dict) or "crs" in obj:
            raise ValueError("Only WGS84 GeoJSON supported")
        typ = obj["type"]
        p = obj.get("coordinates")
        if typ == "FeatureCollection":
            for f in obj["features"]:
                geometry(f)
        elif typ == "Feature":
            geometry(obj["geometry"])
        elif typ == "GeometryCollection":
            for g in obj["geometries"]:
                geometry(g)
        elif typ == "Point":
            add("Point", [p])
        elif typ == "LineString":
            add(typ, p)
        elif typ == "MultiPoint":
            for q in p:
                add("Point", [q])
        elif typ == "MultiLineString":
            for q in p:
                add("LineString", q)
        elif typ == "Polygon":
            for i, ring in enumerate(p):
                add("Polygon-hole" if i else "Polygon-outer", ring)
        elif typ == "MultiPolygon":
            for poly in p:
                geometry({"type": "Polygon", "coordinates": poly})
        else:
            raise ValueError("Unsupported GeoJSON geometry")

    if ext == "geojson":
        geometry(load_json(data))
    elif ext == "gpx":
        doc = xml(data)
        for n in doc.iter():
            t = tag(n)
            if t == "wpt":
                add("Point", [[attr(n, "lon"), attr(n, "lat")]])
            elif t in ("trkseg", "rte"):
                add(
                    "LineString",
                    [
                        [attr(p, "lon"), attr(p, "lat")]
                        for p in n
                        if tag(p) in ("trkpt", "rtept")
                    ],
                )
    else:

        def kpoints(n):
            return [v.split(",") for v in next(nodes(n, "coordinates")).text.split()]

        for n in xml(data).iter():
            t = tag(n)
            if t in ("Point", "LineString"):
                add(t, kpoints(n))
            elif t in ("outerBoundaryIs", "innerBoundaryIs"):
                add(
                    "Polygon-outer" if t == "outerBoundaryIs" else "Polygon-hole",
                    kpoints(n),
                )
    if not coords:
        raise ValueError("No supported geodata coordinates")
    data = {
        "kind": "geopath",
        "coordinates": coords,
        "segments": sizes,
        "types": types,
        "units": "degrees",
    }
    if len(binary_json(data)) > 900000:
        raise ValueError("Geodata exceeds output limit")
    return dict(
        key=digest(binary_json(data)),
        representation="geo-route",
        data=data,
        description=f"{len(coords)} ordered WGS84 longitude/latitude pairs",
    )


def triangle_key(tris):
    hashes = []
    for tri in tris:
        if len(tri) != 3:
            raise ValueError("Expected triangles")
        pts = []
        for point in tri:
            xyz = [float(v) for v in point]
            if len(xyz) != 3 or not all(map(math.isfinite, xyz)):
                raise ValueError("Invalid vertex")
            pts.append(struct.pack(">3d", *(x or 0.0 for x in xyz)))
        hashes.append(
            hashlib.sha256(min(b"".join(pts[i:] + pts[:i]) for i in range(3))).digest()
        )
        if len(hashes) > 500000:
            raise ValueError("Mesh triangle limit exceeded")
    if not hashes:
        raise ValueError("No mesh triangles")
    return digest(b"".join(sorted(hashes)))


def obj_triangles(data):
    points = []
    for line in decode(data).splitlines():
        vals = line.partition("#")[0].split()
        if not vals:
            continue
        if vals[0] == "v":
            if len(vals) not in (4, 7):
                raise ValueError("Unsupported OBJ homogeneous vertex")
            points.append([float(v) for v in vals[1:4]])
        elif vals[0] == "f":
            face = []
            for v in vals[1:]:
                idx = int(v.split("/")[0])
                if idx == 0 or not -len(points) <= idx <= len(points):
                    raise ValueError("Invalid OBJ vertex index")
                face.append(points[idx - 1 if idx > 0 else idx])
            if len(face) < 3:
                raise ValueError("Invalid OBJ face")
            for i in range(1, len(face) - 1):
                yield [face[0], face[i], face[i + 1]]
        elif vals[0] in ("surf", "curv", "curv2", "l", "p"):
            raise ValueError("Unsupported nonmesh OBJ primitives")


def stl_triangles(data):
    if len(data) >= 84 and 84 + 50 * struct.unpack_from("<I", data, 80)[0] == len(data):
        for pos in range(84, len(data), 50):
            yield [struct.unpack_from("<3f", data, pos + 12 + i * 12) for i in range(3)]
    else:
        lines = decode(data).splitlines()
        if (
            not lines
            or not lines[0].strip().startswith("solid")
            or not lines[-1].strip().startswith("endsolid")
        ):
            raise ValueError("Invalid STL")
        vertices = []
        for line in lines:
            vals = line.split()
            if vals and vals[0] == "vertex":
                vertices.append(vals[1:])
            elif vals and vals[0] == "endfacet":
                if len(vertices) != 3:
                    raise ValueError("Invalid STL facet")
                yield vertices
                vertices = []
        if vertices:
            raise ValueError("Incomplete STL facet")


def gltf_parts(data, ext):
    if ext == "glb":
        if len(data) < 20 or struct.unpack_from("<4sII", data) != (
            b"glTF",
            2,
            len(data),
        ):
            raise ValueError("Invalid GLB header")
        p = 12
        chunks = []
        while p < len(data):
            n, t = struct.unpack_from("<I4s", data, p)
            p += 8
            if n > len(data) - p:
                raise ValueError("Truncated GLB")
            chunks.append((t, data[p : p + n]))
            p += n
        if not chunks or chunks[0][0] != b"JSON":
            raise ValueError("Missing GLB JSON")
        doc = load_json(chunks[0][1])
        blob = next((b for t, b in chunks if t == b"BIN\x00"), None)
    else:
        doc, blob = load_json(data), None
    if doc.get("asset", {}).get("version") != "2.0" or doc.get("extensionsRequired"):
        raise ValueError("Unsupported glTF version/required extension")

    def payload(uri):
        if not uri.startswith("data:") or ";base64," not in uri:
            raise ValueError("External glTF resources unsupported")
        return base64.b64decode(uri.split(",", 1)[1], validate=True)

    buffers = []
    for b in doc.get("buffers", []):
        v = payload(b["uri"]) if "uri" in b else blob
        if v is None or len(v) < b["byteLength"]:
            raise ValueError("Truncated glTF buffer")
        buffers.append(v)
    images = []
    for im in doc.get("images", []):
        if "uri" in im:
            v = payload(im["uri"])
        else:
            view = doc["bufferViews"][im["bufferView"]]
            src = buffers[view["buffer"]]
            off = view.get("byteOffset", 0)
            n = view["byteLength"]
            if off < 0 or n <= 0 or off + n > len(src):
                raise ValueError("Invalid glTF image buffer view")
            v = src[off : off + n]
        if not v:
            raise ValueError("Empty glTF image")
        images.append(v)
    return doc, images


def texture_hashes(images):
    Image = require("PIL.Image", "Pillow")
    hashes = []
    total_pixels = 0
    for data in images:
        with Image.open(io.BytesIO(data)) as image:
            count = image.width * image.height
            total_pixels += count
            if (
                count > 16000000
                or total_pixels > 32000000
                or getattr(image, "n_frames", 1) != 1
            ):
                raise ValueError("Oversized or animated mesh texture")
            hashes.append(
                digest(
                    struct.pack(">II", *image.size) + image.convert("RGBA").tobytes()
                )
            )
    return hashes


def mesh(data, ext, method):
    doc = None
    if ext in ("gltf", "glb"):
        doc, images = gltf_parts(data, ext)
    if method == "mesh-textures":
        return sorted(texture_hashes(images))
    if method == "mesh-materials" and doc is not None:
        # A texture index refers to an image. Bind its content so unrelated
        # textures at the same numeric index cannot cause a material match.
        mats = doc.get("materials", [])
        if not mats:
            raise ValueError("No embedded glTF materials")
        return [
            mats,
            doc.get("textures", []),
            doc.get("samplers", []),
            texture_hashes(images),
            [
                [p.get("material") for p in m["primitives"]]
                for m in doc.get("meshes", [])
            ],
        ]
    if method == "mesh-materials" and ext == "obj":
        raise ValueError("External OBJ/MTL material libraries unsupported")
    if ext == "stl":
        return triangle_key(stl_triangles(data))
    if ext == "obj":
        return triangle_key(obj_triangles(data))
    lib = require("trimesh")
    if doc is not None:
        if (
            doc.get("skins")
            or doc.get("animations")
            or any(
                "targets" in p or p.get("mode", 4) != 4
                for m in doc.get("meshes", [])
                for p in m["primitives"]
            )
        ):
            raise ValueError("Only static triangle glTF geometry supported")
    scene = lib.load_scene(
        file_obj=io.BytesIO(data),
        file_type=ext,
        process=False,
        resolver=None,
        allow_remote=False,
    )
    if method == "mesh-materials":
        out = []
        for g in scene.geometry.values():
            if g.visual.kind == "vertex":
                out.append(["vertex", digest(g.visual.vertex_colors.tobytes())])
            elif g.visual.kind == "face":
                out.append(["face", digest(g.visual.face_colors.tobytes())])
            else:
                raise ValueError("No embedded PLY colors")
        return out
    if any(not isinstance(g, lib.Trimesh) for g in scene.geometry.values()):
        raise ValueError("Nontriangle scene geometry unsupported")
    shape = scene.to_geometry()
    if len(shape.faces) > 500000:
        raise ValueError("Mesh triangle limit exceeded")
    return triangle_key(shape.triangles)


def file_stamp(path):
    try:
        info = path.stat()
    except FileNotFoundError:
        return None
    if not stat.S_ISREG(info.st_mode):
        raise ValueError("Expected a regular file")
    return info.st_dev, info.st_ino, info.st_size, info.st_mtime_ns, info.st_ctime_ns


def sqlite_content(path, method):
    # Opening a live WAL database can create a shared-memory file even in
    # read-only mode. Copy the main DB and WAL to a private directory first.
    files = [path, Path(str(path) + "-wal"), Path(str(path) + "-journal")]
    before = [file_stamp(f) for f in files]
    if before[2] and before[2][2]:
        raise ValueError("SQLite rollback journal is active")
    if not before[0] or sum(s[2] for s in before if s) > MAX_INPUT:
        raise ValueError("SQLite snapshot byte limit exceeded")
    with tempfile.TemporaryDirectory() as tmp:
        private = Path(tmp) / "snapshot.db"
        for original, target, stamp in zip(
            files[:2], [private, Path(str(private) + "-wal")], before[:2]
        ):
            if stamp:
                with original.open("rb") as source:
                    contents = bounded(source, stamp[2])
                if len(contents) != stamp[2]:
                    raise ValueError("SQLite source changed during copy")
                target.write_bytes(contents)
        if before != [file_stamp(f) for f in files]:
            raise ValueError("SQLite source changed during snapshot")
        if private.stat().st_size < 100:
            raise ValueError("Invalid SQLite database")
        with (
            contextlib.closing(
                sqlite3.connect(private.as_uri() + "?mode=ro", uri=True, timeout=1)
            ) as src,
            contextlib.closing(sqlite3.connect(":memory:")) as db,
        ):
            src.execute("PRAGMA trusted_schema=OFF")
            src.execute("PRAGMA query_only=ON")
            if (
                src.execute("PRAGMA page_size").fetchone()[0]
                * src.execute("PRAGMA page_count").fetchone()[0]
                > MAX_INPUT
            ):
                raise ValueError("SQLite logical database byte limit exceeded")
            src.backup(db)
            db.execute("PRAGMA trusted_schema=OFF")
            db.execute("PRAGMA query_only=ON")
            if db.execute("PRAGMA quick_check(1)").fetchone() != ("ok",):
                raise ValueError("SQLite integrity check failed")
            schema = db.execute(
                "SELECT type,name,tbl_name,sql FROM sqlite_schema WHERE name NOT GLOB 'sqlite_*' ORDER BY type,name"
            ).fetchall()
            if method == "sqlite-schema":
                return schema
            tables = [name for typ, name, tbl, ddl in schema if typ == "table"]
            ordinary = {
                name: typ for _, name, typ, *_ in db.execute("PRAGMA table_list")
            }
            result = []
            count = 0
            for name in tables:
                if ordinary.get(name) != "table":
                    raise ValueError(
                        "Virtual/shadow tables unsupported for data comparison"
                    )
                quoted = '"' + name.replace('"', '""') + '"'
                rows = []
                cursor = db.execute("SELECT * FROM " + quoted)
                for row in cursor:
                    count += 1
                    if count > 1000000:
                        raise ValueError("SQLite row limit exceeded")
                    typed = []
                    for val in row:
                        if isinstance(val, bytes):
                            typed.append(["blob", digest(val)])
                        elif isinstance(val, float):
                            typed.append(["real", struct.pack(">d", val).hex()])
                        elif val is None:
                            typed.append(["null"])
                        elif isinstance(val, int):
                            typed.append(["integer", val])
                        else:
                            typed.append(["text", val])
                    rows.append(digest(binary_json(typed)))
                result.append([name, [d[0] for d in cursor.description], sorted(rows)])
            if not count:
                raise ValueError("Database has no data rows")
            return result


def structured(data, ext):
    if ext == "xml":
        root = xml(data)
        if not len(root) and not root.attrib and not norm(root.text or ""):
            raise ValueError("Empty XML document")
        return xml_value(root)
    if ext == "json":
        return load_json(data)
    yaml = require("yaml", "PyYAML")

    class Loader(yaml.SafeLoader):
        def compose_node(self, parent, index):
            if self.check_event(yaml.AliasEvent):
                raise ValueError("YAML aliases unsupported")
            return super().compose_node(parent, index)

        def construct_mapping(self, node, deep=False):
            pairs = self.construct_pairs(node, deep=deep)
            if any(not isinstance(k, str) for k, v in pairs):
                raise ValueError("Only string YAML mapping keys supported")
            return unique_object(pairs)

    obj = yaml.load(decode(data), Loader=Loader)
    binary_json(obj)  # Reject non-JSON YAML scalars, tags or special floats.
    return obj


def document_text(data, ext):
    if ext == "pdf":
        with pdf_document(data) as doc:
            return " ".join(page.get_text() for page in doc)
    if ext in ("doc", "ppt"):
        validate_office_conversion(data, ext)
        return require("legacy_office").extract(data, ext)
    if ext in ("docx", "odt", "odp", "pptx"):
        return office_text(data, ext)
    if ext == "rtf":
        return rtf_text(data)
    value = decode(data)
    return html_text(value) if ext in ("html", "htm") else value


def token_hashes(text):
    # Keep the same bottom-k sample independently of traversal order.
    selected = set()
    largest = []
    for match in re.finditer(r"\w+", text.casefold()):
        item = int.from_bytes(hashlib.sha256(match[0].encode()).digest()[:8], "little")
        if item in selected:
            continue
        if len(selected) < 10000:
            selected.add(item)
            heapq.heappush(largest, -item)
        elif item < -largest[0]:
            selected.remove(-heapq.heapreplace(largest, -item))
            selected.add(item)
    if not selected:
        raise ValueError("No word tokens")
    return sorted(selected)


def extract(path: Path, method: str) -> dict:
    path = Path(path)
    if method not in CATALOG:
        raise ValueError("Unknown representation method: " + method)
    ext = path.suffix.lower().lstrip(".")
    if ext not in CATALOG[method]["extensions"] and method not in (
        "text",
        "text-similar",
    ):
        raise ValueError(f"Unsupported .{ext} input for {method}")
    stamp = file_stamp(path)
    if not stamp or not 0 < stamp[2] <= MAX_INPUT:
        raise ValueError("Missing, empty or oversized input")
    if method.startswith("sqlite-"):
        return exact(method, sqlite_content(path, method))
    with path.open("rb") as f:
        data = bounded(f, MAX_INPUT)
    if not data:
        raise ValueError("Empty input")
    if method in ("text", "text-similar", "slides-text", "book-text"):
        value = norm(
            book_text(data, ext) if method == "book-text" else document_text(data, ext)
        )
        feature = exact(method, value)
        if method == "text-similar":
            feature["data"] = {"kind": "tokens", "tokens": token_hashes(value)}
        return feature
    if method == "pages-visual":
        return page_hashes(data, ext)
    if method == "geo-route":
        return geo(data, ext)
    if method == "structured":
        value = structured(data, ext)
    elif method == "svg-structure":
        root = xml(data)
        drawing = {
            "path",
            "rect",
            "circle",
            "ellipse",
            "line",
            "polyline",
            "polygon",
            "text",
            "image",
            "use",
            "foreignObject",
        }
        if tag(root) != "svg" or not any(tag(n) in drawing for n in root.iter()):
            raise ValueError("No SVG elements")
        value = xml_value(root)
    elif method.startswith("table-"):
        value = table(data, ext, method)
    elif method.startswith("subtitles-"):
        value = subtitles(data, ext, method)
    elif method.startswith("playlist-"):
        value = playlist(data, ext, method)
    elif method.startswith("archive-") or method == "disk-tree":
        value = archive_manifest(path.name, data, method, Budget())
    elif method == "midi-notes":
        value = midi_notes(data)
    elif method == "musicxml-notes":
        value = musicxml(data, ext)
    elif method.startswith("email-"):
        value = email_content(data, ext, method)
    elif method.startswith("font-"):
        value = font_content(data, method)
    elif method.startswith("mesh-"):
        value = mesh(data, ext, method)
    else:
        raise ValueError("No extractor for " + method)
    feature = exact(method, value)
    if len(binary_json(feature)) >= MIB:
        raise ValueError("Representation exceeds output limit")
    return feature


if __name__ == "__main__":
    try:
        if sys.argv[1:] == ["methods"]:
            result = methods()
        elif len(sys.argv) == 3:
            result = extract(Path(sys.argv[2]), sys.argv[1])
        else:
            raise ValueError("Usage: representations.py methods | METHOD FILE")
        print(json.dumps(result, ensure_ascii=True, allow_nan=False))
    except Exception as exc:
        print(f"{type(exc).__name__}: {exc}", file=sys.stderr)
        sys.exit(1)
