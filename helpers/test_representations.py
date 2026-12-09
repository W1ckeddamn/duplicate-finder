import gzip
import hashlib
import io
import json
import sqlite3
import struct
import tarfile
import tempfile
import unittest
import zipfile
from email.message import EmailMessage
from pathlib import Path

try:
    import representations as rep
except ModuleNotFoundError:
    rep = None


def package(entries, compression=zipfile.ZIP_STORED):
    out = io.BytesIO()
    with zipfile.ZipFile(out, "w", compression) as archive:
        for name, data in entries.items():
            archive.writestr(name, data)
    return out.getvalue()


class Representations(unittest.TestCase):
    def setUp(self):
        self.assertIsNotNone(rep, "implement the extraction API")
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)

    def feature(self, name, content, method):
        path = self.root / name
        path.write_bytes(content.encode() if isinstance(content, str) else content)
        return rep.extract(path, method)

    def key(self, name, content, method):
        key = self.feature(name, content, method)["key"]
        self.assertRegex(key, "^[a-f0-9]{64}$")
        return key

    def test_normalized_text_and_tokens(self):
        a = self.feature("слово.txt", "Alpha\n  béta Alpha", "text-similar")
        self.assertEqual(a["key"], self.key("a.md", "Alpha be\u0301ta Alpha", "text"))
        tokens = [
            int.from_bytes(hashlib.sha256(t.encode()).digest()[:8], "little")
            for t in ("alpha", "béta")
        ]
        self.assertEqual(a["data"]["tokens"], sorted(tokens))
        self.assertNotEqual(a["key"], self.key("b.txt", "Alpha béta", "text"))

    def test_structured_json_xml_and_html_text(self):
        a = self.key("a.json", '{"a":2,"b":[1]}', "structured")
        self.assertEqual(a, self.key("b.json", '{ "b":[1], "a":2 }', "structured"))
        with self.assertRaises(ValueError):
            self.key("dup.json", '{"a":2,"a":1}', "structured")
        self.assertEqual(
            self.key("a.xml", '<a y="2" x="1">v</a>', "structured"),
            self.key("b.xml", '<a x="1" y="2">v</a>', "structured"),
        )
        self.assertEqual(
            self.key("a.html", "<p>A</p><script>x</script><p>B</p>", "text"),
            self.key("a.txt", "A B", "text"),
        )

    def test_package_document_text_and_ordered_slides(self):
        word = '<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>Hello</w:t></w:r><w:r><w:t>!</w:t></w:r></w:p></w:body></w:document>'
        self.assertEqual(
            self.key("a.docx", package({"word/document.xml": word}), "text"),
            self.key("a.txt", "Hello!", "text"),
        )
        drawing = "http://schemas.openxmlformats.org/drawingml/2006/main"
        pres = "http://schemas.openxmlformats.org/presentationml/2006/main"
        rel = "http://schemas.openxmlformats.org/officeDocument/2006/relationships"
        entries = {
            "ppt/presentation.xml": f'<p:presentation xmlns:p="{pres}" xmlns:r="{rel}"><p:sldIdLst><p:sldId r:id="r2"/><p:sldId r:id="r1"/></p:sldIdLst></p:presentation>',
            "ppt/_rels/presentation.xml.rels": '<Relationships><Relationship Id="r1" Target="slides/slide1.xml"/><Relationship Id="r2" Target="slides/slide2.xml"/></Relationships>',
        }
        for i in (1, 2):
            entries[f"ppt/slides/slide{i}.xml"] = (
                f'<p:sld xmlns:p="{pres}" xmlns:a="{drawing}"><a:p><a:r><a:t>{i}</a:t></a:r></a:p></p:sld>'
            )
        self.assertEqual(
            self.key("a.pptx", package(entries), "slides-text"),
            self.key("a.txt", "2 1", "text"),
        )

    def test_books_rtf_and_svg(self):
        self.assertEqual(
            self.key("a.rtf", r"{\rtf1\ansi Hello\par world}", "text"),
            self.key("a.txt", "Hello world", "text"),
        )
        self.assertEqual(
            self.key(
                "a.fb2",
                "<FictionBook><body><section><p>Hello world</p></section></body></FictionBook>",
                "book-text",
            ),
            self.key("a.txt", "Hello world", "text"),
        )
        entries = {
            "META-INF/container.xml": '<container><rootfiles><rootfile full-path="EPUB/book.opf"/></rootfiles></container>',
            "EPUB/book.opf": '<package><manifest><item id="b" href="b.xhtml"/><item id="a" href="a.xhtml"/></manifest><spine><itemref idref="b"/><itemref idref="a"/></spine></package>',
            "EPUB/a.xhtml": "<p>world</p>",
            "EPUB/b.xhtml": "<p>Hello</p>",
        }
        self.assertEqual(
            self.key("a.epub", package(entries), "book-text"),
            self.key("a.txt", "Hello world", "text"),
        )
        self.assertNotEqual(
            self.key("a.svg", '<svg><path d="M0 0L1 1"/></svg>', "svg-structure"),
            self.key("b.svg", '<svg><path d="M0 0L2 1"/></svg>', "svg-structure"),
        )

    def test_empty_or_unsafe_inputs_fail(self):
        for ext, value, method in [
            ("txt", " \n ", "text"),
            ("txt", b"\x00\x01", "text"),
            ("json", "{}", "structured"),
            ("pdf", b"oops", "text"),
            ("xml", '<!DOCTYPE r [<!ENTITY a "x">]><r>&a;</r>', "structured"),
            ("zip", package({"../a": "hi"}), "archive-content"),
            ("zip", package({}), "archive-tree"),
            ("docx", package({"word/document.xml": "<document/>"}), "text"),
        ]:
            with self.subTest(ext=ext, method=method), self.assertRaises(Exception):
                self.feature("test." + ext, value, method)

    def test_archives_ignore_compression_preserve_paths_and_data(self):
        entries = {"dir/a": "hello", "z": "world"}
        z = package(entries)
        out = io.BytesIO()
        with tarfile.open(fileobj=out, mode="w") as t:
            for name, value in entries.items():
                info = tarfile.TarInfo(name)
                info.size = len(value)
                t.addfile(info, io.BytesIO(value.encode()))
        self.assertEqual(
            self.key("a.zip", z, "archive-content"),
            self.key("a.tar.gz", gzip.compress(out.getvalue()), "archive-content"),
        )
        changed = package({"dir/a": "HELLO", "z": "world"})
        self.assertEqual(
            self.key("a.zip", z, "archive-tree"),
            self.key("b.jar", changed, "archive-tree"),
        )
        self.assertNotEqual(
            self.key("a.zip", z, "archive-content"),
            self.key("b.jar", changed, "archive-content"),
        )
        nested = package({"a": "x"})
        for _ in range(5):
            nested = package({"nested.zip": nested})
        with self.assertRaises(ValueError):
            self.feature("too-deep.zip", nested, "archive-content")
        self.assertEqual(
            self.key("a.gz", gzip.compress(b"hello", mtime=0), "archive-content"),
            self.key("b.gz", gzip.compress(b"hello", mtime=42), "archive-content"),
        )

    def test_table_criteria_and_subtitles_playlists(self):
        self.assertEqual(
            self.key("a.csv", "a,b\n1,2\n", "table-values"),
            self.key("a.tsv", "a\tb\n1\t2\n", "table-values"),
        )
        self.assertEqual(
            self.key("a.csv", "a,b\n1,2\n", "table-structure"),
            self.key("a.csv", "x,y\n3,4\n", "table-structure"),
        )
        sub = "1\n00:00:01,000 --> 00:00:02,000\nHello\n"
        shifted = sub.replace("01,000", "01,500")
        self.assertEqual(
            self.key("a.srt", sub, "subtitles-text"),
            self.key("b.srt", shifted, "subtitles-text"),
        )
        self.assertNotEqual(
            self.key("a.srt", sub, "subtitles-timing"),
            self.key("b.srt", shifted, "subtitles-timing"),
        )
        self.assertEqual(
            self.key("a.m3u8", "#EXTM3U\na\nb\n", "playlist-items"),
            self.key("a.pls", "[playlist]\nFile1=b\nFile2=a", "playlist-items"),
        )
        self.assertNotEqual(
            self.key("a.m3u", "a\nb", "playlist-order"),
            self.key("a.m3u", "b\na", "playlist-order"),
        )

    def test_mesh_notes_geodata_and_email(self):
        obj = "v 0 0 0\nv 0 1 0\nv 1 0 0\nf 1 2 3\n"
        self.assertNotEqual(
            self.key("a.obj", obj, "mesh-geometry"),
            self.key("a.obj", obj.replace("v 1", "v 2"), "mesh-geometry"),
        )
        gpx = '<gpx><trk><trkseg><trkpt lat="4" lon="2"/><trkpt lat="5" lon="3"/></trkseg></trk></gpx>'
        feat = self.feature("a.gpx", gpx, "geo-route")
        self.assertEqual(feat["data"]["kind"], "geopath")
        self.assertEqual(
            feat["key"],
            self.key(
                "a.geojson",
                '{"type":"LineString","coordinates":[[2,4],[3,5]]}',
                "geo-route",
            ),
        )
        track = b"\x00\xc0\x01\x00\x90\x3c\x40\x60\x80\x3c\x00\x00\xff\x2f\x00"
        midi = (
            b"MThd"
            + struct.pack(">IHHH", 6, 0, 1, 96)
            + b"MTrk"
            + struct.pack(">I", len(track))
            + track
        )
        self.assertNotEqual(
            self.key("a.mid", midi, "midi-notes"),
            self.key("b.mid", midi.replace(b"\x3c", b"\x3d"), "midi-notes"),
        )
        score = "<score-partwise><part id='P1'><measure><attributes><divisions>1</divisions></attributes><note><pitch><step>C</step><octave>4</octave></pitch><duration>1</duration></note></measure></part></score-partwise>"
        self.assertNotEqual(
            self.key("a.musicxml", score, "musicxml-notes"),
            self.key(
                "b.musicxml", score.replace("<step>C", "<step>D"), "musicxml-notes"
            ),
        )
        msg = EmailMessage()
        msg["Subject"] = "one"
        msg.set_content("Hi there")
        msg.add_attachment(
            b"abc", maintype="application", subtype="octet-stream", filename="p.bin"
        )
        a = msg.as_bytes()
        msg.replace_header("Subject", "two")
        for method in ("email-body", "email-attachments"):
            self.assertEqual(
                self.key("a.eml", a, method), self.key("b.eml", msg.as_bytes(), method)
            )

    def test_sqlite_data_is_order_independent_schema_is_separate(self):
        keys = []
        for i, values in enumerate(([1, 2, 2], [2, 1, 2], [1, 2])):
            path = self.root / f"{i}.db"
            conn = sqlite3.connect(path)
            conn.execute("CREATE TABLE t (val INTEGER)")
            conn.executemany("INSERT INTO t VALUES (?)", [(v,) for v in values])
            conn.commit()
            conn.close()
            before = path.read_bytes()
            keys.append(
                tuple(
                    rep.extract(path, m)["key"]
                    for m in ("sqlite-schema", "sqlite-data")
                )
            )
            self.assertEqual(before, path.read_bytes())
        self.assertEqual(keys[0], keys[1])
        self.assertEqual(keys[1][0], keys[2][0])
        self.assertNotEqual(keys[1][1], keys[2][1])

    def test_catalog(self):
        catalog = rep.methods()
        for m in catalog:
            self.assertTrue({"id", "label", "extensions", "dependencies"} <= m.keys())
        self.assertLessEqual(
            set(
                "text text-similar structured table-values table-formulas table-structure table-style slides-text pages-visual book-text subtitles-text subtitles-timing playlist-items playlist-order archive-tree archive-content midi-notes musicxml-notes email-body email-attachments font-glyphs font-metadata mesh-geometry mesh-materials geo-route sqlite-data sqlite-schema disk-tree svg-structure".split()
            ),
            {m["id"] for m in catalog},
        )


def fat12_image(content):
    size = 512
    image = bytearray(size * 100)
    image[:3] = b"\xeb\x3c\x90"
    struct.pack_into(
        "<HBHBHHBHHHII", image, 11, size, 1, 1, 1, 16, 100, 0xF8, 1, 1, 1, 0, 0
    )
    image[510:512] = b"\x55\xaa"
    image[size : size + 5] = b"\xf8\xff\xff\xff\x0f"
    root = 2 * size
    image[root : root + 11] = b"NOTE    TXT"
    image[root + 11] = 32
    struct.pack_into("<HI", image, root + 26, 2, len(content))
    image[3 * size : 3 * size + len(content)] = content
    return bytes(image)


class MoreFormats(unittest.TestCase):
    setUp = Representations.setUp
    key = Representations.key
    feature = Representations.feature

    def pkg(self, name):
        import importlib

        try:
            return importlib.import_module(name)
        except ImportError:
            self.skipTest("optional local package " + name)

    def test_structured_json_preserves_scalar_types(self):
        self.assertNotEqual(
            self.key("a.json", '"1"', "structured"),
            self.key("b.json", "1", "structured"),
        )

    def test_fat_disk_reader_and_cycle_rejection(self):
        self.assertNotEqual(
            self.key("a.img", fat12_image(b"hi"), "disk-tree"),
            self.key("b.img", fat12_image(b"no"), "disk-tree"),
        )
        bad = bytearray(fat12_image(b"hi"))
        bad[515:517] = b"\x02\x00"
        with self.assertRaises(ValueError):
            self.feature("a.img", bad, "disk-tree")

    def test_archive_validates_paths_types_and_budgets(self):
        from unittest.mock import patch

        z = io.BytesIO()
        with zipfile.ZipFile(z, "w") as archive:
            e = zipfile.ZipInfo("link")
            e.create_system = 3
            e.external_attr = 0o120777 << 16
            archive.writestr(e, "target")
        with self.assertRaises(ValueError):
            self.feature("a.zip", z.getvalue(), "archive-content")
        for limit, n in (("MAX_MEMBER", 2), ("MAX_TOTAL", 4), ("MAX_MEMBERS", 1)):
            with patch.object(rep, limit, n), self.assertRaises(ValueError):
                self.feature(
                    "a.zip", package({"one": "123", "two": "456"}), "archive-tree"
                )
        with self.assertRaises(ValueError):
            self.feature("a.zip", package({"a": "x", "a/b": "y"}), "archive-tree")

    def test_spreadsheet_formulas_styles_values_are_independent(self):
        openpyxl = self.pkg("openpyxl")
        from openpyxl.styles import Font

        def sheet(formula, color):
            wb = openpyxl.Workbook()
            ws = wb.active
            ws["A1"] = 5
            ws["B2"] = formula
            ws["A1"].font = Font(color=color)
            b = io.BytesIO()
            wb.save(b)
            return b.getvalue()

        a, b, c = (
            sheet("=A1+1", "FF0000"),
            sheet("=A1+2", "FF0000"),
            sheet("=A1+1", "0000FF"),
        )
        self.assertNotEqual(
            self.key("a.xlsx", a, "table-formulas"),
            self.key("b.xlsx", b, "table-formulas"),
        )
        self.assertEqual(
            self.key("a.xlsx", a, "table-style"), self.key("b.xlsx", b, "table-style")
        )
        self.assertNotEqual(
            self.key("a.xlsx", a, "table-style"), self.key("c.xlsx", c, "table-style")
        )
        self.assertEqual(
            self.key("a.xlsx", a, "table-structure"),
            self.key("b.xlsx", b, "table-structure"),
        )
        with self.assertRaises(ValueError):
            self.feature("a.xlsx", a, "table-values")
        ods = lambda v: package(
            {
                "content.xml": f'<document><table name="Sheet"><table-row><table-cell value-type="float" value="{v}"><p>{v}</p></table-cell></table-row></table></document>'
            }
        )
        self.assertNotEqual(
            self.key("a.ods", ods(2), "table-values"),
            self.key("b.ods", ods(3), "table-values"),
        )

    def test_pdf_pages_and_ordered_comics(self):
        fitz = self.pkg("pymupdf")
        Image = self.pkg("PIL.Image")
        d = fitz.open()
        p = d.new_page(width=200, height=100)
        p.insert_text((15, 60), "Test page", fontsize=24)
        b = d.tobytes()
        d.close()
        self.assertEqual(
            self.key("a.pdf", b, "text"), self.key("a.txt", "Test page", "text")
        )
        self.assertEqual(
            len(self.feature("a.pdf", b, "pages-visual")["data"]["hashes"]), 1
        )

        def page(flip):
            im = Image.new("L", (90, 80))
            im.paste(255, (0 if not flip else 45, 0, 45 if not flip else 90, 80))
            out = io.BytesIO()
            im.save(out, format="PNG")
            return out.getvalue()

        a, b = page(False), page(True)
        one = self.feature(
            "a.cbz", package({"p10.png": a, "p2.png": b}), "pages-visual"
        )["data"]["hashes"]
        two = self.feature(
            "b.cbz", package({"p1.png": a, "p2.png": b}), "pages-visual"
        )["data"]["hashes"]
        self.assertEqual(one, list(reversed(two)))
        self.assertNotEqual(one, two)

    def test_iso_7z_and_rar(self):
        import os, subprocess, binascii

        py7zr = self.pkg("py7zr")
        out = io.BytesIO()
        with py7zr.SevenZipFile(out, "w") as archive:
            archive.writestr(b"hello", "a.txt")
        self.assertEqual(
            self.key("a.7z", out.getvalue(), "archive-content"),
            self.key("a.zip", package({"a.txt": "hello"}), "archive-content"),
        )
        data = b"hello"
        name = b"a.txt"

        def header(typ, flags, body):
            value = struct.pack("<BHH", typ, flags, 7 + len(body)) + body
            return struct.pack("<H", binascii.crc32(value) & 65535) + value

        head = header(0x73, 0, bytes(6))
        file = header(
            0x74,
            0x8000,
            struct.pack(
                "<IIBIIBBHI",
                len(data),
                len(data),
                2,
                binascii.crc32(data),
                0,
                20,
                0x30,
                len(name),
                32,
            )
            + name,
        )
        rar = b"Rar!\x1a\x07\x00" + head + file + data + header(0x7B, 0, b"")
        self.assertEqual(
            self.key("a.rar", rar, "archive-content"),
            self.key("a.zip", package({"a.txt": "hello"}), "archive-content"),
        )
        if os.name == "nt":
            src = self.root / "entry.txt"
            src.write_text("hello", encoding="utf8")
            image = self.root / "fs.iso"
            subprocess.run(
                [
                    "tar",
                    "-cf",
                    str(image),
                    "--format=iso9660",
                    "-C",
                    str(self.root),
                    src.name,
                ],
                check=True,
                capture_output=True,
            )
            key = rep.extract(image, "disk-tree")["key"]
            self.assertRegex(key, "^[a-f0-9]{64}$")
            self.assertEqual(key, self.key("fs.img", image.read_bytes(), "disk-tree"))

    def test_yaml_duplicate_and_alias(self):
        self.pkg("yaml")
        self.assertEqual(
            self.key("a.yaml", "b: 2\na: 1", "structured"),
            self.key("b.json", '{"a":1,"b":2}', "structured"),
        )
        for text in ("a: 1\na: 2", "a: &a [1,2]\nb: *a"):
            with self.assertRaises(ValueError):
                self.feature("a.yaml", text, "structured")

    def test_font_names_and_contours_generated(self):
        self.pkg("fontTools")
        from fontTools.fontBuilder import FontBuilder
        from fontTools.pens.ttGlyphPen import TTGlyphPen

        def make(move, name):
            fb = FontBuilder(1000, isTTF=True)
            fb.setupGlyphOrder([".notdef", "A"])
            fb.setupCharacterMap({65: "A"})
            pen = TTGlyphPen(None)
            pen.moveTo((20, 0))
            pen.lineTo((400 + move, 800))
            pen.lineTo((800, 0))
            pen.closePath()
            fb.setupGlyf({".notdef": TTGlyphPen(None).glyph(), "A": pen.glyph()})
            fb.setupHorizontalMetrics({n: (900, 20) for n in [".notdef", "A"]})
            fb.setupHorizontalHeader(ascent=800, descent=-200)
            fb.setupNameTable({"familyName": name, "styleName": "Regular"})
            fb.setupOS2()
            fb.setupPost()
            fb.setupMaxp()
            stream = io.BytesIO()
            fb.save(stream)
            return stream.getvalue()

        a, b, c = make(0, "Test"), make(10, "Test"), make(0, "Other")
        self.assertEqual(
            self.key("a.ttf", a, "font-glyphs"), self.key("c.ttf", c, "font-glyphs")
        )
        self.assertNotEqual(
            self.key("a.ttf", a, "font-glyphs"), self.key("b.ttf", b, "font-glyphs")
        )
        self.assertNotEqual(
            self.key("a.ttf", a, "font-metadata"), self.key("c.ttf", c, "font-metadata")
        )

    def test_glb_ply_stl_obj_geometry_agree(self):
        lib = self.pkg("trimesh")
        mesh = lib.Trimesh(
            vertices=[[0, 0, 0], [0, 1, 0], [1, 0, 0]], faces=[[0, 1, 2]], process=False
        )
        expected = self.key("a.stl", mesh.export(file_type="stl"), "mesh-geometry")
        for ext in ("obj", "ply", "glb"):
            self.assertEqual(
                expected,
                self.key("a." + ext, mesh.export(file_type=ext), "mesh-geometry"),
            )
        with self.assertRaises(ValueError):
            self.feature(
                "a.gltf",
                '{"asset":{"version":"2.0"},"buffers":[{"uri":"http://localhost/test","byteLength":20}]}',
                "mesh-geometry",
            )

    def test_wal_snapshot_preserves_source_and_current_rows(self):
        path = self.root / "live.sqlite"
        conn = sqlite3.connect(path)
        self.addCleanup(conn.close)
        conn.execute("PRAGMA journal_mode=WAL")
        conn.execute("CREATE TABLE t(n)")
        conn.execute("INSERT INTO t VALUES (1)")
        conn.commit()
        stamp = path.stat().st_mtime_ns
        a = rep.extract(path, "sqlite-data")
        conn.execute("INSERT INTO t VALUES (2)")
        conn.commit()
        self.assertNotEqual(a["key"], rep.extract(path, "sqlite-data")["key"])
        self.assertEqual(stamp, path.stat().st_mtime_ns)

    def test_xml_depth_ods_encryption_and_svg_empty(self):
        for name, data, method in [
            ("deep.xml", "<r>" * 160 + "x" + "</r>" * 160, "structured"),
            (
                "bad.odt",
                package(
                    {
                        "content.xml": "<doc><p>visible</p></doc>",
                        "META-INF/manifest.xml": "<manifest><encryption-data/></manifest>",
                    }
                ),
                "text",
            ),
            ("empty.svg", "<svg><metadata>author</metadata></svg>", "svg-structure"),
        ]:
            with self.subTest(name=name), self.assertRaises(ValueError):
                self.feature(name, data, method)

    def test_empty_text_in_xml_does_not_conflate_significant_spaces(self):
        a = self.key("a.xml", "<p>one <b>item</b></p>", "structured")
        b = self.key("b.xml", "<p>one<b>item</b></p>", "structured")
        self.assertNotEqual(a, b)

    def test_sqlite_empty_virtual_and_read_only_source(self):
        db = self.root / "s.db"
        conn = sqlite3.connect(db)
        conn.execute("CREATE TABLE t(a)")
        conn.close()
        with self.assertRaises(ValueError):
            rep.extract(db, "sqlite-data")
        with sqlite3.connect(db) as conn:
            self.addCleanup(conn.close)
            try:
                conn.execute("CREATE VIRTUAL TABLE items USING fts5(content)")
            except sqlite3.OperationalError:
                self.skipTest("SQLite build without FTS5")
            conn.execute("INSERT INTO items VALUES ('hello')")
        with self.assertRaises(ValueError):
            rep.extract(db, "sqlite-data")

    def test_nonfinite_3d_geo_and_short_segments_fail(self):
        values = [
            ("geo-route", "a.geojson", '{"type":"LineString","coordinates":[[0,1]]}'),
            ("geo-route", "a.geojson", '{"type":"Point","coordinates":[190,12]}'),
            ("mesh-geometry", "a.obj", "v nan 2 0\nv 0 1 0\nv 1 0 0\nf 1 2 3"),
        ]
        for method, name, data in values:
            with self.subTest(name=name), self.assertRaises(ValueError):
                self.feature(name, data, method)

    def test_unicode_tokens_use_minimum_distinct_hashes(self):
        words = [f"word{i}" for i in range(10200)]
        f = self.feature("a.txt", " ".join(words + words[:2]), "text-similar")
        expected = sorted(
            int.from_bytes(hashlib.sha256(w.encode()).digest()[:8], "little")
            for w in words
        )[:10000]
        self.assertEqual(f["data"]["tokens"], expected)

    def test_slide_text_compares_reading_order(self):
        a = package(
            {
                "content.xml": "<presentation><page><p>abc</p><p>de</p></page><page><p>f</p></page></presentation>"
            }
        )
        b = package(
            {
                "content.xml": "<presentation><page><p>abc</p></page><page><p>de</p><p>f</p></page></presentation>"
            }
        )
        # The documented slide-text method compares the reading-order text stream.
        self.assertEqual(
            self.key("a.odp", a, "slides-text"), self.key("b.odp", b, "slides-text")
        )

    def test_spreadsheet_style_includes_row_column_dimensions(self):
        wb = self.pkg("openpyxl").Workbook()
        wb.active["A1"] = "value"

        def write(width):
            wb.active.column_dimensions["A"].width = width
            s = io.BytesIO()
            wb.save(s)
            return s.getvalue()

        self.assertNotEqual(
            self.key("a.xlsx", write(10), "table-style"),
            self.key("b.xlsx", write(20), "table-style"),
        )

    def test_mail_corrupt_transfer_encoding_fails(self):
        data = b"From: a@b.invalid\nContent-Type: text/plain\nContent-Transfer-Encoding: base64\n\nU2FtcGxl@@\n"
        with self.assertRaises(ValueError):
            self.feature("a.eml", data, "email-body")

    def test_mesh_embedded_material_and_texture(self):
        import base64

        doc = {
            "asset": {"version": "2.0"},
            "materials": [{"pbrMetallicRoughness": {"baseColorFactor": [1, 0, 0, 1]}}],
            "images": [
                {
                    "uri": "data:image/png;base64,"
                    + base64.b64encode(b"not_an_image").decode()
                }
            ],
        }
        with self.assertRaises(Exception):
            self.feature("bad.gltf", json.dumps(doc), "mesh-textures")

    def test_office_conversion_validates_container_before_invoking_renderer(self):
        for entries, msg in [
            ({"../evil.xml": "x"}, "Unsafe archive"),
            ({"word/vbaProject.bin": "data"}, "Active content"),
        ]:
            with self.assertRaisesRegex(ValueError, msg):
                self.feature("unsafe.docx", package(entries), "pages-visual")

    def test_subtitle_cues_support_vtt_voice_and_ass_timing(self):
        vtt = "WEBVTT\n\n00:01.000 --> 00:02.000\n<v Sam>Hello</v>"
        ass = "[Events]\nFormat: Layer, Start, End, Style, Text\nDialogue: 0,0:00:01.00,0:00:02.00,Default,Hello"
        for m in ("subtitles-timing", "subtitles-text"):
            self.assertEqual(self.key("a.vtt", vtt, m), self.key("b.ass", ass, m))

    def test_globally_bounded_gzip_xz_bz2_zstd_streams(self):
        import bz2, lzma

        zst = self.pkg("zstandard")
        value = b"one stream"
        expected = self.key("a.gz", gzip.compress(value), "archive-content")
        for ext, data in [
            ("xz", lzma.compress(value)),
            ("bz2", bz2.compress(value)),
            ("zst", zst.ZstdCompressor().compress(value)),
        ]:
            self.assertEqual(expected, self.key("file." + ext, data, "archive-content"))

    def test_gltf_embedded_texture_compares_decoded_pixels_and_material_values(self):
        import base64

        Image = self.pkg("PIL.Image")

        def build(color, fmt):
            out = io.BytesIO()
            Image.new("RGB", (8, 8), "red").save(out, format=fmt)
            doc = {
                "asset": {"version": "2.0"},
                "images": [
                    {
                        "uri": "data:image/"
                        + fmt
                        + ";base64,"
                        + base64.b64encode(out.getvalue()).decode()
                    }
                ],
                "materials": [{"pbrMetallicRoughness": {"baseColorFactor": color}}],
            }
            return json.dumps(doc)

        a, b, c = (
            build([1, 0, 0, 1], "PNG"),
            build([1, 0, 0, 1], "BMP"),
            build([0, 1, 0, 1], "PNG"),
        )
        self.assertEqual(
            self.key("a.gltf", a, "mesh-textures"),
            self.key("b.gltf", b, "mesh-textures"),
        )
        self.assertNotEqual(
            self.key("a.gltf", a, "mesh-materials"),
            self.key("c.gltf", c, "mesh-materials"),
        )


if __name__ == "__main__":
    unittest.main()
