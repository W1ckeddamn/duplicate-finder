import struct
import unittest

try:
    import legacy_office as legacy
except ImportError:
    legacy = None


def record(kind, payload=b'', instance=0, container=False):
    return struct.pack('<HHI', instance << 4 | (15 if container else 0), kind, len(payload)) + payload


def word_streams(text='Hello Ж世界\r', obsolete='DELETED', compressed=False):
    word = bytearray(4096)
    struct.pack_into('<HH', word, 0, 0xA5EC, 0xC1)
    struct.pack_into('<H', word, 10, 0x200)
    struct.pack_into('<H', word, 32, 14)
    struct.pack_into('<H', word, 62, 22)
    struct.pack_into('<I', word, 64, len(word))
    count = len(text.encode('utf-16le')) // 2
    struct.pack_into('<I', word, 76, count)
    struct.pack_into('<H', word, 152, 93)
    raw = text.encode('ascii' if compressed else 'utf-16le')
    word[2048:2048 + len(raw)] = raw
    word[3000:3000 + len(obsolete)] = obsolete.encode()
    pcd = struct.pack('<HIH', 0, (2048 * 2 | 0x40000000) if compressed else 2048, 0)
    plc = struct.pack('<II', 0, count) + pcd
    clx = b'\x02' + struct.pack('<I', len(plc)) + plc
    table = bytearray(4096)
    table[:len(clx)] = clx
    struct.pack_into('<II', word, 154 + 33 * 8, 0, len(clx))
    # One CHPX FKP run with no exceptions, covering the text.
    struct.pack_into('<II', word, 154 + 12 * 8, 128, 12)
    struct.pack_into('<III', table, 128, 2048, 2048 + len(raw), 7)
    struct.pack_into('<II', word, 3584, 2048, 2048 + len(raw))
    word[4095] = 1
    return bytes(word), bytes(table)


def ppt_streams(extra_doc=b''):
    old = record(1006, record(4000, 'OBSOLETE'.encode('utf-16le')), container=True)
    slide = record(1006, record(0xF00D, record(4000, 'Shape Ω'.encode('utf-16le'))), container=True)
    notes = record(1008, record(4000, 'SECRET NOTES'.encode('utf-16le')), container=True)
    listing = record(4080, record(1011, struct.pack('<IIIII', 2, 0, 1, 256, 0)) + record(4000, 'Title 世界'.encode('utf-16le')), container=True)
    doc = record(1000, listing + extra_doc, container=True)
    stream = b'\0' * 8 + old
    slideoff = len(stream)
    stream += slide + notes
    docoff = len(stream)
    stream += doc
    diroff = len(stream)
    stream += record(6002, struct.pack('<III', 1 | 2 << 20, docoff, slideoff))
    editoff = len(stream)
    stream += record(4085, struct.pack('<IHBBIIIIHH', 256, 0, 0, 3, 0, diroff, 1, 3, 0, 0))
    current = record(4086, struct.pack('<IIIHHBBH', 20, 0xE391C05F, editoff, 0, 0x3F4, 0, 3, 0))
    return stream, current


class LegacyTests(unittest.TestCase):
    def setUp(self):
        self.assertIsNotNone(legacy, 'bounded legacy extractor is missing')

    def test_word_unicode_main_story_ignores_unreferenced_deleted_bytes(self):
        self.assertEqual(legacy.word_text(*word_streams()), 'Hello Ж世界\r')

    def test_word_style_hidden_main_story_remains_literal_text(self):
        # Regression for confusing persisted main-story text with visible text.
        # A synthetic Normal paragraph style carries sprmCFVanish=1. The
        # reader must retain the story, not infer visibility from empty CHPX.
        import representations as r
        word, table = word_streams('Style-hidden literal text\r')
        word, table = bytearray(word), bytearray(table)
        name = struct.pack('<H', 6) + 'Normal\0'.encode('utf-16le')
        papx = struct.pack('<HH', 2, 0)  # default paragraph style index zero
        chpx = struct.pack('<HHB', 3, 0x083C, 1) + b'\0'
        std_size = 10 + len(name) + len(papx) + len(chpx)
        std = struct.pack('<5H', 0, 0xFFF1, 2, std_size, 0) + name + papx + chpx
        stshi = struct.pack('<9H', 1, 10, 0, 0, 0, 0, 0, 0, 0)
        stylesheet = struct.pack('<H', len(stshi)) + stshi + struct.pack('<H', len(std)) + std
        table[256:256 + len(stylesheet)] = stylesheet
        struct.pack_into('<II', word, 154 + 8, 256, len(stylesheet))
        value = r.document_text(compound({'WordDocument': word, '1Table': table}), 'doc')
        self.assertEqual(value, 'Style-hidden literal text\r')

    def test_word_ascii_compressed_piece(self):
        self.assertEqual(legacy.word_text(*word_streams('ASCII\r', compressed=True)), 'ASCII\r')

    def test_word_rejects_corrupt_piece_bounds(self):
        w, t = word_streams()
        t = bytearray(t)
        struct.pack_into('<I', t, 15, 0x100000)
        with self.assertRaisesRegex(ValueError, 'bound|truncat'):
            legacy.word_text(w, t)

    def test_word_rejects_character_exceptions_including_deleted_revision(self):
        w, t = word_streams()
        w = bytearray(w)
        w[3592] = 20
        w[3624:3628] = b'\x03\x00\x08\x01'
        with self.assertRaisesRegex(ValueError, 'character|revision'):
            legacy.word_text(w, t)

    def test_ppt_current_slide_text_excludes_obsolete_and_notes(self):
        self.assertEqual(legacy.ppt_text(*ppt_streams()), 'Title 世界\nShape Ω')

    def test_ppt_rejects_truncated_record(self):
        p, c = ppt_streams()
        with self.assertRaisesRegex(ValueError, 'bound|truncat'):
            legacy.ppt_text(p[:-1], c)

    def test_ppt_rejects_edit_cycle(self):
        p, c = ppt_streams()
        p = bytearray(p)
        off = struct.unpack_from('<I', c, 16)[0]
        struct.pack_into('<I', p, off + 16, off)
        with self.assertRaisesRegex(ValueError, 'edit'):
            legacy.ppt_text(p, c)

# A generated CFB v3 fixture with regular-sector streams (no external tools).
def compound(streams):
    streams = {name: data.ljust(4096, b'\0') for name, data in streams.items()}
    if len(streams) > 3:
        raise ValueError('fixture directory has three stream slots')
    header = bytearray(512)
    header[:8] = bytes.fromhex('d0cf11e0a1b11ae1')
    struct.pack_into('<HHHH', header, 24, 0x3e, 3, 0xfffe, 9)
    struct.pack_into('<H', header, 32, 6)
    struct.pack_into('<IIIIIIIII', header, 40, 0, 1, 0, 0, 4096, 0xfffffffe, 0, 0xfffffffe, 0)
    struct.pack_into('<109I', header, 76, 1, *([0xffffffff] * 108))
    directory = bytearray(512)
    fat = [0xffffffff] * 128
    fat[0], fat[1] = 0xfffffffe, 0xfffffffd

    def entry(index, name, kind, start, size, right=0xffffffff, child=0xffffffff):
        off = index * 128
        encoded = (name + '\0').encode('utf-16le')
        directory[off:off + len(encoded)] = encoded
        struct.pack_into('<HBBIII', directory, off + 64, len(encoded), kind, 1, 0xffffffff, right, child)
        struct.pack_into('<IQ', directory, off + 116, start, size)
    entry(0, 'Root Entry', 5, 0xfffffffe, 0, child=1)
    sectors = []
    sector = 2
    for index, (name, data) in enumerate(streams.items(), 1):
        n = len(data) // 512
        entry(index, name, 2, sector, len(data), right=index + 1 if index < len(streams) else 0xffffffff)
        for j in range(n):
            fat[sector + j] = sector + j + 1 if j < n - 1 else 0xfffffffe
        sectors.append(data)
        sector += n
    return bytes(header + directory + struct.pack('<128I', *fat)) + b''.join(sectors)


class LegacyIntegrationTests(unittest.TestCase):
    def test_doc_dispatch_uses_local_parser(self):
        import representations as r
        w, t = word_streams()
        self.assertEqual(r.document_text(compound({'WordDocument': w, '1Table': t}), 'doc'), 'Hello Ж世界\r')

    def test_ppt_dispatch_uses_local_parser(self):
        import representations as r
        p, c = ppt_streams()
        self.assertEqual(r.document_text(compound({'PowerPoint Document': p, 'Current User': c}), 'ppt'), 'Title 世界\nShape Ω')

    def test_doc_encryption_rejected(self):
        import representations as r
        w, t = word_streams()
        w = bytearray(w)
        struct.pack_into('<H', w, 10, 0x300)
        with self.assertRaisesRegex(ValueError, 'encrypted'):
            r.document_text(compound({'WordDocument': w, '1Table': t}), 'doc')

    def test_doc_macro_stream_rejected(self):
        import representations as r
        w, t = word_streams()
        with self.assertRaisesRegex(ValueError, 'Active content'):
            r.document_text(compound({'WordDocument': w, '1Table': t, 'VBA': b'active'}), 'doc')

class LegacyAdversarialTests(unittest.TestCase):
    def test_ppt_newest_document_overrides_earlier_edit(self):
        p, c = ppt_streams()
        oldedit = struct.unpack_from('<I', c, 16)[0]
        olddir = struct.unpack_from('<I', p, oldedit + 20)[0]
        docoff, slideoff = struct.unpack_from('<II', p, olddir + 12)
        doclen = struct.unpack_from('<I', p, docoff + 4)[0] + 8
        newdoc = p[docoff:docoff + doclen].replace('Title 世界'.encode('utf-16le'), 'Fresh 世界'.encode('utf-16le'))
        newdocoff = len(p)
        p += newdoc
        diroff = len(p)
        p += record(6002, struct.pack('<II', 1 | 1 << 20, newdocoff))
        editoff = len(p)
        p += record(4085, struct.pack('<IHBBIIIIHH', 256, 0, 0, 3, oldedit, diroff, 1, 3, 0, 0))
        c = bytearray(c)
        struct.pack_into('<I', c, 16, editoff)
        self.assertEqual(legacy.ppt_text(p, c), 'Fresh 世界\nShape Ω')

    def test_ppt_rejects_internal_vba_record(self):
        p, c = ppt_streams(record(0x03ff, record(0x0400, b'\0' * 12), container=True))
        with self.assertRaisesRegex(ValueError, 'active|VBA'):
            legacy.ppt_text(p, c)

    def test_ppt_rejects_null_in_compressed_text(self):
        p, c = ppt_streams()
        p = p.replace('Title 世界'.encode('utf-16le'), b'A\0B\0C\0D\0E\0F\0G\0H\0')
        # An actual TextBytes atom, not UTF-16 text.
        off = p.index(b'A\0B\0C\0D\0E\0F\0G\0H\0')
        p = bytearray(p)
        struct.pack_into('<H', p, off - 6, 4008)
        with self.assertRaisesRegex(ValueError, 'text|character'):
            legacy.ppt_text(p, c)

    def test_word_rejects_missing_character_property_coverage(self):
        w, t = word_streams()
        w = bytearray(w)
        struct.pack_into('<II', w, 154 + 12 * 8, 0, 0)
        with self.assertRaisesRegex(ValueError, 'character'):
            legacy.word_text(w, t)

    def test_word_rejects_piece_revision_modifier(self):
        w, t = word_streams()
        t = bytearray(t)
        struct.pack_into('<H', t, 19, 1)
        with self.assertRaisesRegex(ValueError, 'modifier|revision'):
            legacy.word_text(w, t)

    def test_word_rejects_encrypted_stream_directly(self):
        w, t = word_streams()
        w = bytearray(w)
        struct.pack_into('<H', w, 10, 0x100)
        with self.assertRaisesRegex(ValueError, 'Encrypted'):
            legacy.word_text(w, t)

    def test_word_rejects_fields_instead_of_hashing_field_instruction(self):
        with self.assertRaisesRegex(ValueError, 'fields'):
            legacy.word_text(*word_streams('visible\x13SECRET\x14result\x15\r'))


class LegacyBudgetTests(unittest.TestCase):
    def test_ppt_aliases_cannot_expand_text_without_bound(self):
        from unittest.mock import patch
        text = 'X' * 1000
        slide = record(1006, record(0xF00D, record(4008, text.encode())), container=True)
        p = b'\0' * 8 + slide
        docoff = len(p)
        refs = b''.join(record(1011, struct.pack('<IIIII', i, 0, 1, i + 256, 0)) for i in range(2, 12))
        p += record(1000, record(4080, refs, container=True), container=True)
        diroff = len(p)
        p += record(6002, struct.pack('<I', 1 | 11 << 20) + struct.pack('<11I', docoff, *([8] * 10)))
        editoff = len(p)
        p += record(4085, struct.pack('<IHBBIIIIHH', 256, 0, 0, 3, 0, diroff, 1, 12, 0, 0))
        c = record(4086, struct.pack('<IIIHHBBH', 20, 0xE391C05F, editoff, 0, 0x3F4, 0, 3, 0))
        with patch.object(legacy, 'LIMIT', 4096):
            with self.assertRaisesRegex(ValueError, 'text.*limit'):
                legacy.ppt_text(p, c)


if __name__ == '__main__':
    unittest.main()
