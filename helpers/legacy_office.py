"""Bounded, read-only MS-DOC / MS-PPT text readers.

No Office process is invoked. These are literal persisted-text representations,
never renderers. DOC styles and PAPX are not interpreted, so style-hidden main
story text is included. See legacy-quality-report.md for supported variants.
"""
import io
import struct

LIMIT = 64 * 1024 * 1024
MAX_RECORDS = 100000


def chunk(data, offset, size):
    if offset < 0 or size < 0 or offset > len(data) or size > len(data) - offset:
        raise ValueError('Legacy Office truncated structure or invalid bounds')
    return data[offset:offset + size]


def uint(data, offset, size=4):
    return int.from_bytes(chunk(data, offset, size), 'little')


def word_text(word, table):
    """Literal Word97 main story; reject direct CHPX/piece property modifiers.

    Styles and paragraph properties are not evaluated. Consequently this can
    include style-hidden text and is not a visible-text/rendering equivalence.
    """
    if len(word) > LIMIT or len(table) > LIMIT:
        raise ValueError('Legacy Office byte limit exceeded')
    if uint(word, 0, 2) != 0xA5EC or uint(word, 2, 2) != 0xC1:
        raise ValueError('Only Word 97 binary DOC is supported')
    if uint(word, 10, 2) & 0x8103:
        raise ValueError('Encrypted, template or glossary DOC unsupported')
    if uint(word, 32, 2) != 14 or uint(word, 62, 2) != 22 or uint(word, 152, 2) != 93:
        raise ValueError('Unsupported Word 97 FIB layout')
    cbmac = uint(word, 64)
    word = chunk(word, 0, cbmac)
    count = uint(word, 76)
    if not 0 < count <= LIMIT // 2:
        raise ValueError('Invalid Word main-story character count')
    if uint(word, 100) or uint(word, 104):
        raise ValueError('Word textbox stories unsupported')

    def pair(index):
        return uint(word, 154 + 8 * index), uint(word, 158 + 8 * index)

    # Reject direct character exceptions, including direct deletion revisions.
    # This says nothing about inherited style/PAPX visibility properties.
    off, size = pair(12)
    bte = chunk(table, off, size)
    if size < 12 or (size - 4) % 8:
        raise ValueError('Unsupported or missing Word character property index')
    runs = (size - 4) // 8
    if runs > MAX_RECORDS:
        raise ValueError('Word character property run count limit exceeded')
    boundaries = [uint(bte, i * 4) for i in range(runs + 1)]
    if any(a >= b for a, b in zip(boundaries, boundaries[1:])):
        raise ValueError('Invalid Word character property bounds')
    for i in range(runs):
        page = chunk(word, uint(bte, 4 * (runs + 1) + 4 * i) * 512, 512)
        n = page[511]
        if not 1 <= n <= 101 or 4 * (n + 1) + n > 511:
            raise ValueError('Invalid Word character property page')
        fc = [uint(page, j * 4) for j in range(n + 1)]
        if fc[0] != boundaries[i] or fc[-1] != boundaries[i + 1] or any(a >= b for a, b in zip(fc, fc[1:])):
            raise ValueError('Invalid Word character property coverage')
        if any(page[4 * (n + 1):4 * (n + 1) + n]):
            raise ValueError('Word character exceptions/revisions unsupported')

    off, size = pair(33)
    clx = chunk(table, off, size)
    if not clx or clx[0] != 2 or uint(clx, 1) != len(clx) - 5:
        raise ValueError('Unsupported Word CLX property modifiers or piece table')
    plc = clx[5:]
    if len(plc) < 16 or (len(plc) - 4) % 12:
        raise ValueError('Invalid Word piece table bounds')
    pieces = (len(plc) - 4) // 12
    if pieces > MAX_RECORDS:
        raise ValueError('Word piece count limit exceeded')
    cp = [uint(plc, i * 4) for i in range(pieces + 1)]
    if cp[0] != 0 or cp[-1] < count or any(a >= b for a, b in zip(cp, cp[1:])):
        raise ValueError('Invalid Word piece character bounds')
    parts = []
    for i in range(pieces):
        if cp[i] >= count:
            break
        pos = 4 * (pieces + 1) + i * 8
        if uint(plc, pos + 6, 2):
            raise ValueError('Word piece property modifiers/revisions unsupported')
        fc = uint(plc, pos + 2)
        if fc & 0x80000000:
            raise ValueError('Invalid Word piece offset')
        compressed = bool(fc & 0x40000000)
        offset = (fc & 0x3FFFFFFF) // (2 if compressed else 1)
        length = (min(cp[i + 1], count) - cp[i]) * (1 if compressed else 2)
        if not boundaries[0] <= offset < offset + length <= boundaries[-1]:
            raise ValueError('Word text outside character property bounds')
        raw = chunk(word, offset, length)
        if compressed and any(b >= 128 for b in raw):
            raise ValueError('Non-ASCII compressed Word code pages unsupported')
        parts.append(raw.decode('ascii' if compressed else 'utf-16le', errors='strict'))
    text = ''.join(parts)
    if any(ord(c) < 32 and c not in '\t\n\r\x07\x0b\x0c' for c in text):
        raise ValueError('Word fields, objects or special text controls unsupported')
    return text.replace('\x07', '\t')


class Records:
    def __init__(self, data):
        if len(data) > LIMIT:
            raise ValueError('PowerPoint byte limit exceeded')
        self.data = data
        self.count = 0

    def at(self, offset, end=None):
        self.count += 1
        if self.count > MAX_RECORDS:
            raise ValueError('PowerPoint record limit exceeded')
        end = len(self.data) if end is None else end
        header = chunk(self.data, offset, 8)
        flags, kind, size = struct.unpack('<HHI', header)
        if offset + 8 + size > end:
            raise ValueError('PowerPoint truncated record bounds')
        payload = chunk(self.data, offset + 8, size)
        return flags, kind, payload, offset + 8 + size

    def children(self, start, end):
        while start < end:
            flags, kind, payload, nxt = self.at(start, end)
            yield start, flags, kind, payload
            start = nxt


def ppt_text(presentation, current):
    """Read only slides referenced by the current document persist object."""
    if len(current) > LIMIT:
        raise ValueError('PowerPoint Current User byte limit exceeded')
    if uint(current, 2, 2) != 4086 or uint(current, 12) != 0xE391C05F:
        raise ValueError('Unsupported or encrypted PowerPoint Current User')
    reader = Records(presentation)
    offset = uint(current, 16)
    directory = {}
    document_id = None
    edits = 0
    while offset:
        edits += 1
        if edits > 10000:
            raise ValueError('PowerPoint edit count limit exceeded')
        flags, kind, payload, _ = reader.at(offset)
        if flags or kind != 4085 or len(payload) != 28 or payload[6:8] != b'\0\3':
            raise ValueError('Unsupported/encrypted PowerPoint user edit')
        previous, persistoff, docid = (uint(payload, p) for p in (8, 12, 16))
        if previous >= offset or not previous < persistoff < offset:
            raise ValueError('Invalid PowerPoint edit chain bounds')
        if document_id is None:
            document_id = docid
        f, k, entries, _ = reader.at(persistoff)
        if f or k != 6002:
            raise ValueError('Invalid PowerPoint persist directory')
        p = 0
        seen = set()
        while p < len(entries):
            descriptor = uint(entries, p)
            p += 4
            first, n = descriptor & 0xFFFFF, descriptor >> 20
            if not first or not n or first + n > 0x100000:
                raise ValueError('Invalid PowerPoint persist identifier bounds')
            for identifier in range(first, first + n):
                target = uint(entries, p)
                p += 4
                if identifier in seen or target >= persistoff:
                    raise ValueError('Invalid PowerPoint persist entry bounds')
                seen.add(identifier)
                directory.setdefault(identifier, target)
                if len(directory) > MAX_RECORDS:
                    raise ValueError('PowerPoint persist count limit exceeded')
        offset = previous
    if document_id != 1 or document_id not in directory:
        raise ValueError('Missing PowerPoint current document')
    docoff = directory[document_id]
    flags, kind, payload, end = reader.at(docoff)
    if flags & 15 != 15 or kind != 1000:
        raise ValueError('Invalid PowerPoint document container')
    _reject_ppt_active(reader, docoff + 8, end, 0)
    slide_lists = [(p, b) for p, f, k, b in reader.children(docoff + 8, end) if k == 4080 and f == 15]
    if len(slide_lists) != 1:
        raise ValueError('Missing/ambiguous PowerPoint current slide list')
    listoff, listing = slide_lists[0]
    slides = []
    seen_slides = set()
    text_budget = [0]
    current_parts = None
    for p, f, k, b in reader.children(listoff + 8, listoff + 8 + len(listing)):
        if k == 1011:
            if f or len(b) != 20:
                raise ValueError('Unsupported PowerPoint slide reference')
            identifier = uint(b, 0)
            if identifier not in directory or identifier in seen_slides:
                raise ValueError('Missing/duplicate PowerPoint current slide')
            seen_slides.add(identifier)
            current_parts = []
            slides.append((identifier, current_parts))
        elif k in (4000, 4008):
            if current_parts is None:
                raise ValueError('PowerPoint text without current slide')
            _append_text(current_parts, _ppt_string(k, b), text_budget)
    for identifier, parts in slides:
        slideoff = directory[identifier]
        f, k, b, slideend = reader.at(slideoff)
        if f & 15 != 15 or k != 1006:
            raise ValueError('Invalid PowerPoint current slide container')
        _slide_text(reader, slideoff + 8, slideend, parts, 0, text_budget)
    if not slides:
        raise ValueError('No PowerPoint presentation slides')
    return '\n'.join('\n'.join(parts) for _, parts in slides)


def _ppt_string(kind, data):
    text = data.decode('utf-16le' if kind == 4000 else 'latin1', errors='strict')
    if any(ord(c) < 32 and c not in '\t\n\r\x0b' for c in text):
        raise ValueError('Unsupported PowerPoint text character')
    return text


def _reject_ppt_active(reader, start, end, depth):
    if depth > 64:
        raise ValueError('PowerPoint nesting limit exceeded')
    for p, flags, kind, data in reader.children(start, end):
        # VBA info and external object lists need semantic validation beyond
        # this text-only reader. Reject even when their payload claims empty.
        if kind in (0x03FF, 0x0400, 0x0409, 0x1011, 0x1015, 0x1018):
            raise ValueError('PowerPoint VBA or active/external content unsupported')
        if flags & 15 == 15:
            _reject_ppt_active(reader, p + 8, p + 8 + len(data), depth + 1)


def _append_text(parts, text, budget):
    budget[0] += len(text)
    if budget[0] > LIMIT // 2:
        raise ValueError('PowerPoint decoded text character limit exceeded')
    parts.append(text)


def _slide_text(reader, start, end, parts, depth, budget, textbox=False):
    if depth > 64:
        raise ValueError('PowerPoint nesting limit exceeded')
    for p, flags, kind, data in reader.children(start, end):
        if kind in (4000, 4008):
            if not textbox:
                raise ValueError('Unsupported PowerPoint text placement')
            _append_text(parts, _ppt_string(kind, data), budget)
        elif kind in (0x1011, 0x1015, 0x1018):
            raise ValueError('PowerPoint active content unsupported')
        elif flags & 15 == 15 or kind == 0xF00D:
            _slide_text(reader, p + 8, p + 8 + len(data), parts, depth + 1, budget, kind == 0xF00D)


def extract(data, ext):
    """Parse bounded streams after the shared OLE active-content validator."""
    import olefile
    if len(data) > LIMIT:
        raise ValueError('Legacy Office input byte limit exceeded')
    with olefile.OleFileIO(io.BytesIO(data), raise_defects=olefile.DEFECT_INCORRECT) as ole:
        def read(name):
            size = ole.get_size(name)
            if size > LIMIT:
                raise ValueError('Legacy Office stream byte limit exceeded')
            with ole.openstream(name) as stream:
                value = stream.read(size + 1)
            if len(value) != size:
                raise ValueError('Legacy Office truncated stream')
            return value
        if ext == 'doc':
            word = read('WordDocument')
            return word_text(word, read('1Table' if uint(word, 10, 2) & 0x200 else '0Table'))
        if ext == 'ppt':
            return ppt_text(read('PowerPoint Document'), read('Current User'))
        raise ValueError('Unsupported legacy Office extension')
