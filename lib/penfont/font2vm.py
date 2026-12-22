r"""A font's outlines -> the pen-span tables a raven project draws text from.

This is the generator half of `lib/penfont`; the other half is `engine.rav`,
the raven module that reads the tables this writes.

    python lib/penfont/font2vm.py --project myproject
    python lib/penfont/font2vm.py --project myproject --fonts "a.ttf,b.ttf:0"
    python lib/penfont/font2vm.py --project myproject --instance wght=700
    python lib/penfont/font2vm.py --project myproject --ligatures
    python lib/penfont/font2vm.py --project myproject --ligatures --features calt,ss01
    python lib/penfont/font2vm.py --project myproject --stage dist/page
    python lib/penfont/font2vm.py --project myproject --stats
    python lib/penfont/font2vm.py --out some/module

`--project` installs into `<project>/src/penfont`: `font.rav` and a copy of
`engine.rav` beside it, plus the `case` module in `<project>/src/case` and its
53 blank costumes in `<project>/assets/cs_blank.svg`. The engine calls `case`
to tell an ASCII uppercase letter from its lowercase, since Scratch's own string
comparison folds case. `--out` writes the two penfont files to an explicit
module directory, the case module beside it, and the blank asset under the
parent's `assets`; `--lay` and `--engine` point `--stats`, `--stage` and
`--preview` at another project's layout or another copy of the engine.

Which characters, and from which font: every code point the chosen fonts map
in their `cmap`, taken as the union of the chain; the first font in the chain
that maps a code point draws it. `--fonts PATH[:FACE],...` sets that chain, and
`--font`/`--face` replace its first entry. `--set` selects a built-in preset
(`maple`, `yahei`). There are no charset lists and no character-subset option:
the generated table is the complete inventory of the configured font files.

How a code point is stored: as the canonical ASCII token `g` followed by seven
decimal digits (`g0000041`). Keys are therefore case-invariant and sort in
code-point order. `font_chars` holds every glyph row, including optional
ligature rows; `font_at`/`font_runs`/`font_adv` and `font_run` hold its spans.
Case aliases are separate sorted tables: `font_fold_chars`/`font_fold_at` map
a raw character (by Unicode lowercase folding) to the default row of its case
group, and `font_cap_chars`/`font_cap_at` map `\cX` to the group's capital
variant. The text language is run-time text, not raven syntax: raw ASCII `A`
draws its capital through `case`, other raw characters draw their group's
default (`Ω` draws `ω`), `\cA` the capital, `\u{41}` exactly U+0041 in
hexadecimal (one to six digits), `\\` a backslash, `\n` or a real newline a
break.

Why spans and not outlines: Scratch's pen draws a line and has no fill block, so
a glyph is a horizontal span per scan row. The reference raster is `REF_ROWS`
scan rows to the em, sampled at row centres, non-zero winding; drawing at size S
scales by S / REF_ROWS. `--stage` renders the project's own text from the
tables and through FreeType, and refuses to pass if the ink leaves the box the
pen may move in.

Ligatures: `--ligatures` adds the first font's GSUB ligatures as extra rows,
keyed by the concatenation of their canonical tokens; `--features` chooses the
lookup features (default `rlig,clig,liga,calt`) and `PF_LIG_MAX` in the engine
limits the search length. The generator reads that constant from the engine so
the two agree. A ligature row stores the whole sequence's advance.

Variable fonts: `--axes` prints a font's axes and named instances; `--instance
wght=700` pins the chain to one point before its cmap and outlines are read.

Output in the module directory:

    font.rav     the tables plus FONT_ROWS, FONT_CAP, FONT_LIG
    engine.rav   a copy of the library module

`--stats` rasterises a sample from the runs and through FreeType and reports
their overlap. `--stage PREFIX` writes PREFIX-tables.png, PREFIX-freetype.png
and PREFIX.gray, checking ink stays inside the Scratch pen box. `--preview PNG`
draws the project's current page from the runs only. Those three read
`--lay` (default `src/sprites/text.rav` under `--project`, or the current
directory) and the engine copy beside this tool or `--engine`.
"""

from __future__ import annotations

import argparse
import math
import re
import sys
from itertools import product
from pathlib import Path

from fontTools.pens.basePen import BasePen
from fontTools.ttLib import TTCollection

HERE = Path(__file__).resolve().parent
ENGINE = HERE / "engine.rav"
CASE = HERE.parent / "case"

# Where a project put the two files, by default: `src/penfont`, beside whatever
# else its raven sources are.
DEFAULT_OUT = Path("src") / "penfont"
# The demo's page layout, which `--stats`/`--stage`/`--preview` read so that the
# page they check is the page the project draws rather than a copy of the numbers.
DEFAULT_LAY = Path("src") / "sprites" / "text.rav"

# A font set is a first font and the fonts behind it. The first font that has a
# character draws it, so the chain is what covers a gap rather than what mixes
# two designs on purpose.
#
# Neither of these has Hangul, so Malgun Gothic is behind both and Korean comes
# from there. Both paths are this machine's; `--fonts` replaces the chain.
SETS = {
    "maple": {
        "fonts": [
            (r"C:\Users\Dilem\AppData\Local\Microsoft\Windows\Fonts\MapleMono-NF-CN-Regular.ttf", 0),
            (r"C:\Windows\Fonts\malgun.ttf", 0),
        ],
    },
    "yahei": {
        "fonts": [(r"C:\Windows\Fonts\msyh.ttc", 0), (r"C:\Windows\Fonts\malgun.ttf", 0)],
    },
}

REF_ROWS = 48  # scan rows to the em, and the units one row is
TOL = 0.2  # how far a curve may leave its chord before it is split, in rows
# The features a ligature comes from, in the order they are applied: the ones a
# script cannot do without, then the common and contextual ones. `calt` is where
# a programming font keeps its arrows and operators, and `liga`/`clig` where a
# text font keeps `fi` and `fl`. Discretionary ligatures (`dlig`) are off, which
# is what a reader expects unless they ask.
LIG_FEATURES = ("rlig", "clig", "liga", "calt")
# Fallback for the longest key the engine will look for, used only when
# `engine.rav` cannot be read for its own `PF_LIG_MAX`. A ligature longer than
# the reader's limit is not carried: the key would never be found, and a table
# that carries it would be lying about what the reader draws.
DEFAULT_LIG_MAX = 16


def sort_key(s: str) -> bytes:
    """What Scratch's `<` compares two keys by, so the table can be searched.

    Not the code point. A Scratch string is a string of UTF-16 code units, so a
    character outside the basic plane is two of them and orders by the first --
    below U+E000, where its code point would put it last. Both sides lowercase
    before comparing, which is why this is on the lowercased key.
    """
    return s.lower().encode("utf-16-be")


def load_font(path: str, face: int):
    """A font from either a plain file or a collection, by face index."""
    from fontTools.ttLib import TTFont

    try:
        return TTCollection(path, lazy=True).fonts[face]
    except Exception:
        return TTFont(path, fontNumber=face, lazy=True)


def instantiate(font, location: dict):
    """A variable font pinned to a point on its axes, as the static font it draws.

    A variable font is one file with a weight, a width and so on as axes rather
    than as separate files, and `location` is what to set them to. An axis the
    font does not have is left alone, and a font with no axes at all is handed
    back unchanged, so a chain of a variable font and its fell-back companion
    can take the same specification.
    """
    if not location or font.get("fvar") is None:
        return font
    from fontTools.varLib import instancer

    tags = {a.axisTag for a in font["fvar"].axes}
    here = {tag: value for tag, value in location.items() if tag in tags}
    if not here:
        return font
    return instancer.instantiateVariableFont(font, here, inplace=False, updateFontNames=False)


def variation_axes(font, location: dict):
    """The axis values a source is pinned to, in `fvar` order, for PIL.

    PIL opens the original file and pins it the same way, so the FreeType side
    of `--stats` and `--stage` draws the instance the tables were built from.
    """
    if not location or font.get("fvar") is None:
        return None
    return [location.get(a.axisTag, a.defaultValue) for a in font["fvar"].axes]


def describe_axes(font) -> None:
    """An axis a line, and a named instance a line, of one variable font."""
    name = font["name"].getDebugName(4) or font["name"].getDebugName(1) or "font"
    fvar = font.get("fvar")
    if fvar is None:
        print(f"{name}: no axes")
        return
    print(f"{name}: " + ", ".join(
        f"{a.axisTag} {a.minValue:g}..{a.maxValue:g} (default {a.defaultValue:g})"
        for a in fvar.axes))
    for inst in fvar.instances:
        label = font["name"].getDebugName(inst.subfamilyNameID) or "?"
        coords = ", ".join(f"{a.axisTag}={inst.coordinates[a.axisTag]:g}" for a in fvar.axes)
        print(f"  {label}: {coords}")


def token(cp: int) -> str:
    """The canonical, case-invariant key of one code point."""
    return f"g{cp:07d}"


def inventory(cmaps) -> list[int]:
    """Every code point any configured font maps, in code-point order."""
    cps = set()
    for cmap in cmaps:
        cps.update(cmap.keys())
    return sorted(cp for cp in cps if 0 <= cp <= 0x10FFFF and not 0xD800 <= cp <= 0xDFFF)


def fold_groups(cps):
    """Code points grouped by the string Scratch lowercases them to."""
    groups: dict[str, list[int]] = {}
    for cp in cps:
        groups.setdefault(chr(cp).lower(), []).append(cp)
    return groups


def alias_tables(cps):
    """The fold and capital alias tables, sorted in Scratch comparison order."""
    groups = fold_groups(cps)
    entries = []
    for key, members in groups.items():
        members.sort()
        default = next((cp for cp in members if chr(cp).lower() == chr(cp)), members[0])
        entries.append((key, default, members))
    entries.sort(key=lambda e: e[0].encode("utf-16-be"))
    fold_chars = [chr(default) for _, default, _ in entries]
    fold_tokens = [token(default) for _, default, _ in entries]
    cap_chars, cap_tokens = [], []
    fold_default = {}
    for key, default, members in entries:
        for cp in members:
            fold_default[chr(cp)] = chr(default)
        fold_default[key] = chr(default)
        caps = [cp for cp in members if cp != default]
        if caps:
            cap_chars.append(chr(default))
            cap_tokens.append(token(min(caps)))
    return fold_chars, fold_tokens, cap_chars, cap_tokens, fold_default


# ------------------------------------------------------------- outline -> ink --


def decompose(font, glyph_name: str, tol_font: float):
    """The glyph's contours as polylines in font units, curves flattened.

    `BasePen` is what turns a recorded glyph into one call per segment and, more
    to the point, resolves TrueType's implied on-curve points -- the midpoint
    between two off-curve points, and the contour that has no on-curve point at
    all -- which a raw recording leaves for the caller.
    """
    contours: list[list[tuple[float, float]]] = []
    current: list[tuple[float, float]] = []

    class Flatten(BasePen):
        def _moveTo(self, pt):
            if len(current) > 2:
                contours.append(current[:])
            current[:] = [pt]

        def _lineTo(self, pt):
            current.append(pt)

        def _qCurveToOne(self, p1, p2):
            quad(current[-1], p1, p2, 0)

        def _curveToOne(self, *pts):
            raise SystemExit("this font is cubic; only quadratic is flattened")

        def _closePath(self):
            if len(current) > 2:
                contours.append(current[:])
            current.clear()

        def _endPath(self):
            self._closePath()

    def quad(p0, p1, p2, depth):
        dx, dy = p2[0] - p0[0], p2[1] - p0[1]
        span = math.hypot(dx, dy)
        if depth >= 12 or span == 0:
            current.append(p2)
            return
        if abs((p1[0] - p0[0]) * dy - (p1[1] - p0[1]) * dx) / span <= tol_font:
            current.append(p2)
            return
        a = ((p0[0] + p1[0]) / 2, (p0[1] + p1[1]) / 2)
        b = ((p1[0] + p2[0]) / 2, (p1[1] + p2[1]) / 2)
        m = ((a[0] + b[0]) / 2, (a[1] + b[1]) / 2)
        quad(p0, a, m, depth + 1)
        quad(m, b, p2, depth + 1)

    font.getGlyphSet()[glyph_name].draw(Flatten(font.getGlyphSet()))
    if len(current) > 2:
        contours.append(current[:])
    return contours


def spans(contours, upem: int) -> list[tuple[int, int, int]]:
    """Scan rows over the contours -> (row, first column, past the last column)."""
    if not contours:
        return []
    s = REF_ROWS / upem
    scaled = [[(x * s, y * s) for x, y in c] for c in contours]
    ys = [y for c in scaled for _, y in c]
    out: list[tuple[int, int, int]] = []
    for k in range(math.floor(min(ys) - 0.5), math.ceil(max(ys) - 0.5) + 1):
        y = k + 0.5
        crossings: list[tuple[float, int]] = []
        for c in scaled:
            for i in range(len(c)):
                x0, y0 = c[i]
                x1, y1 = c[(i + 1) % len(c)]
                # Half-open in y, so a vertex crossed at is counted once.
                if (y0 <= y < y1) or (y1 <= y < y0):
                    t = (y - y0) / (y1 - y0)
                    crossings.append((x0 + t * (x1 - x0), 1 if y1 > y0 else -1))
        if len(crossings) < 2:
            continue
        crossings.sort()
        wind = 0
        run = 0.0
        for x, d in crossings:
            if wind == 0:
                run = x
            wind += d
            if wind == 0:
                a = math.ceil(run - 0.5)
                b = math.floor(x - 0.5)
                if b >= a:
                    out.append((k, a, b + 1))
    return out


# --------------------------------------------------------------- ligatures --
#
# A ligature is a run of characters the font draws as one glyph: `->` in a
# programming font, `fi` in a text one. It has no code point, so it is not in
# the cmap and the only place it exists is the GSUB table, which is a small
# substitution engine of its own. What is here is the part of that engine a
# ligature needs -- single, ligature and chaining-context substitutions,
# applied in the order the features list them.
#
# The sequences are not written down in this file. A contextual rule names the
# glyphs it matches, so its coverage is a candidate sequence; the candidates are
# shaped, and one that comes back as a single inked glyph with blanks around it
# is a ligature. That is the font's own answer, rather than a list here that a
# font could disagree with.


def ligature_lookups(font, features=LIG_FEATURES):
    """The GSUB lookups the given features are made of, in application order."""
    gsub = font.get("GSUB")
    if gsub is None:
        return []
    by_tag: dict[str, list[int]] = {}
    for rec in gsub.table.FeatureList.FeatureRecord:
        by_tag.setdefault(rec.FeatureTag, []).extend(rec.Feature.LookupListIndex)
    out, seen = [], set()
    for tag in features:
        for li in by_tag.get(tag, []):
            if li not in seen:
                seen.add(li)
                out.append(li)
    return out


def context_match(s, glyphs, pos):
    """A chaining-context subtable's first matching rule, or None.

    The answer is what the record list needs: which rules to apply, how many
    glyphs of the input they consumed, and the buffer they apply to.
    """
    fmt = getattr(s, "Format", None)
    if fmt == 3:
        inp = [set(c.glyphs) for c in s.InputCoverage]
        back = [set(c.glyphs) for c in (s.BacktrackCoverage or [])]
        ahead = [set(c.glyphs) for c in (s.LookAheadCoverage or [])]
        if any(not c for c in inp + back + ahead):
            return None
        if pos + len(inp) > len(glyphs) or pos < len(back):
            return None
        if not all(glyphs[pos + i] in inp[i] for i in range(len(inp))):
            return None
        if not all(glyphs[pos - 1 - i] in back[i] for i in range(len(back))):
            return None
        if pos + len(inp) + len(ahead) > len(glyphs):
            return None
        if not all(glyphs[pos + len(inp) + i] in ahead[i] for i in range(len(ahead))):
            return None
        return glyphs, len(inp), s.SubstLookupRecord
    if fmt == 1 and hasattr(s, "ChainSubRuleSet"):
        cov = s.Coverage.glyphs
        if glyphs[pos] not in cov:
            return None
        idx = cov.index(glyphs[pos])
        if idx >= len(s.ChainSubRuleSet) or not s.ChainSubRuleSet[idx]:
            return None
        for r in s.ChainSubRuleSet[idx].ChainSubRule:
            back = list(r.Backtrack or [])
            more = list(r.Input or [])
            ahead = list(r.LookAhead or [])
            if pos < len(back):
                continue
            if any(glyphs[pos - 1 - i] != back[i] for i in range(len(back))):
                continue
            if glyphs[pos + 1:pos + 1 + len(more)] != more:
                continue
            if glyphs[pos + 1 + len(more):pos + 1 + len(more) + len(ahead)] != ahead:
                continue
            return glyphs, 1 + len(more), r.SubstLookupRecord
    return None


def apply_lookup(font, li, glyphs, pos):
    """Apply GSUB lookup `li` anchored at `pos` -> (glyphs, advance, matched).

    A rule that matched but records nothing still answers `True`: in the real
    engine the first matching rule at a position wins, and a guard rule is how a
    font stops a shorter ligature from forming inside a longer one.
    """
    lookup = font["GSUB"].table.LookupList.Lookup[li]
    typ = lookup.LookupType
    if typ == 1:
        for s in lookup.SubTable:
            if glyphs[pos] in s.mapping:
                return glyphs[:pos] + [s.mapping[glyphs[pos]]] + glyphs[pos + 1:], 1, True
        return glyphs, 1, False
    if typ == 4:
        best = None
        for s in lookup.SubTable:
            for lig in s.ligatures.get(glyphs[pos], []):
                comp = list(lig.Component)
                if glyphs[pos + 1:pos + 1 + len(comp)] == comp:
                    if best is None or len(comp) > len(best[1]):
                        best = (lig.LigGlyph, comp)
        if best:
            return glyphs[:pos] + [best[0]] + glyphs[pos + 1 + len(best[1]):], 1 + len(best[1]), True
        return glyphs, 1, False
    if typ == 6:
        for s in lookup.SubTable:
            got = context_match(s, glyphs, pos)
            if got is None:
                continue
            out, consumed, records = got
            for rec in records:
                out, _, _ = apply_lookup(font, rec.LookupListIndex, out, pos + rec.SequenceIndex)
            return out, consumed, True
    return glyphs, 1, False


def shape(font, glyphs, lookups):
    """Run the lookups, in order, over a glyph buffer and hand back what is left."""
    for li in lookups:
        if font["GSUB"].table.LookupList.Lookup[li].LookupType not in (1, 4, 6):
            continue
        pos = 0
        while pos < len(glyphs):
            glyphs, advance, _ = apply_lookup(font, li, glyphs, pos)
            pos += max(1, advance)
    return glyphs


def combine(choices, cap):
    """Every sequence a rule's positions can stand for, or nothing.

    A position is a list of the strings its glyph can stand for -- one character
    for a glyph with a code point, a whole sequence for a ligature already
    found -- and a rule is a sequence of those, so the answer is their product.
    A rule with no answer at some position is dropped: `SPC`, the blank a font
    leaves where a ligature swallowed a character, is the usual one. A rule
    whose product is enormous is dropped too, rather than explored.
    """
    if not choices or len(choices) > cap or any(not c for c in choices):
        return set()
    total = 1
    for c in choices:
        total *= len(c)
    if total > 4096:
        return set()
    return {"".join(combo) for combo in product(*choices)}


def glyph_choices(name, resolve):
    """What one glyph stands for, or None for a blank or a component."""
    got = resolve(name)
    return sorted(got) if got else None


def coverage_choices(coverage, resolve):
    """What a coverage class stands for, or None if nothing in it does."""
    out = set()
    for g in coverage.glyphs:
        got = resolve(g)
        if got:
            out.update(got)
    return sorted(out) if out else None


def ligature_candidates(font, lookups, resolve, cap, backtrack=False):
    """The sequences the font's own rules could draw as one glyph.

    Only a rule that substitutes something is a candidate. Its input is the
    characters it matches and its lookahead the ones after, and its backtrack
    the ones before, so the three together are the sequence it acts on and the
    substitution lands on the last character of it. This over-generates on
    purpose -- a candidate that does not shape to a ligature is dropped a moment
    later -- because a font's rules overlap and the shaping is the only thing
    that decides.

    The backtrack is only read once the input alone has been tried, because the
    characters it names have usually been substituted already by a shorter
    ligature, which is what the round of `font_ligatures` that asks for it is
    for; taking it in the first pass multiplies the candidates for nothing.
    """
    out = set()
    table = font["GSUB"].table
    for li in lookups:
        lookup = table.LookupList.Lookup[li]
        for s in lookup.SubTable:
            if lookup.LookupType == 4:
                for first, ligs in s.ligatures.items():
                    for lig in ligs:
                        names = [first] + list(lig.Component)
                        choices = [glyph_choices(n, resolve) for n in names]
                        if all(c is not None for c in choices):
                            out |= combine(choices, cap)
            elif lookup.LookupType == 6:
                fmt = getattr(s, "Format", None)
                if fmt == 3:
                    if not s.SubstLookupRecord:
                        continue
                    coverages = (list(reversed(s.BacktrackCoverage or [])) if backtrack else []) \
                        + list(s.InputCoverage) + list(s.LookAheadCoverage or [])
                    choices = [coverage_choices(c, resolve) for c in coverages]
                    if all(c is not None for c in choices):
                        out |= combine(choices, cap)
                elif fmt == 1 and hasattr(s, "ChainSubRuleSet"):
                    cov = s.Coverage.glyphs
                    for i, rules in enumerate(s.ChainSubRuleSet):
                        if not rules or i >= len(cov):
                            continue
                        for r in rules.ChainSubRule:
                            if not r.SubstLookupRecord:
                                continue
                            names = (list(reversed(r.Backtrack or [])) if backtrack else []) + [cov[i]] \
                                + list(r.Input or []) + list(r.LookAhead or [])
                            choices = [glyph_choices(n, resolve) for n in names]
                            if all(c is not None for c in choices):
                                out |= combine(choices, cap)
    return out


def detect_ligature(font, seq, cmap, no_ink, hmtx, lookups):
    """What a sequence shapes to, or None: (glyphs, advance, inked).

    A sequence is a ligature when shaping it changes it and something draws ink.
    The font may do that as one glyph -- Maple Mono's `==` is one glyph with the
    first character blanked -- or as several: Cascadia Code's `->` is a hyphen
    half and a greater half, and neither stands for the whole run on its own.
    `inked` is how many of the result carry ink, which is what says whether one
    of them can be read back as the whole sequence.
    """
    base = [cmap.get(ord(ch)) for ch in seq]
    if not all(base):
        return None
    out = shape(font, base, lookups)
    if out == base:
        return None
    inked = [g for g in out if not no_ink(g)]
    if not inked:
        return None
    return tuple(out), sum(hmtx[g][0] for g in out), inked


def font_ligatures(font, cap, features=LIG_FEATURES):
    """The font's ligatures: (key, glyph names, advance) each.

    `key` is the lowercased sequence and `glyph names` the glyphs the font draws
    it with, in order and each at the pen position the one before it leaves; the
    caller composes them into the runs the pen draws. The advance is the width
    of the whole sequence, in font units.

    A ligature can be made of other ligatures -- a font that draws `-------`
    extends the run it has already drawn -- so the rules are read again with
    every ligature found so far standing for the characters it replaced, until a
    pass learns nothing it did not know. That is what makes a chain of rules
    come out as one sequence.
    """
    if font.get("GSUB") is None:
        return []
    cmap = font.getBestCmap()
    rev: dict[str, str] = {}
    for cp, name in cmap.items():
        rev.setdefault(name, chr(cp))
    gs = font.getGlyphSet()
    hmtx = font["hmtx"]
    inkless: dict[str, bool] = {}

    def no_ink(name: str) -> bool:
        if name not in inkless:
            from fontTools.pens.boundsPen import BoundsPen

            pen = BoundsPen(gs)
            gs[name].draw(pen)
            inkless[name] = not pen.bounds
        return inkless[name]

    lookups = ligature_lookups(font, features)
    found: dict[str, tuple] = {}
    known: dict[str, str] = {}

    def resolve(name):
        if name in rev:
            return [rev[name]]
        seq = known.get(name)
        return [seq] if seq else None

    for round_ in range(6):
        learned = False
        for seq in sorted(ligature_candidates(font, lookups, resolve, cap, backtrack=round_ > 0)):
            # A backslash or a break cannot stand in the text language's key, so
            # a ligature that needs one is not a key a reader could ever build.
            if not 2 <= len(seq) <= cap or any(ch in "\\\n\r" for ch in seq):
                continue
            got = detect_ligature(font, seq, cmap, no_ink, hmtx, lookups)
            if got is None:
                continue
            out, advance, inked = got
            found.setdefault(seq.lower(), (out, advance))
            # Only a glyph that draws the whole run on its own can stand for the
            # characters of the sequence in a longer rule; a half of an arrow
            # stands for half of it and is no use to the next round.
            if len(inked) == 1 and inked[0] not in known:
                known[inked[0]] = seq
                learned = True
        if not learned:
            break
    return [(key,) + found[key] for key in sorted(found)]


def build_ligatures(font, cap, features=LIG_FEATURES, fold_default=None,
                    src: int = 0) -> list["Glyph"]:
    """The font's own ligatures as rows of their canonical token sequence."""
    upem = font["head"].unitsPerEm
    hmtx = font["hmtx"]
    tol = TOL * upem / REF_ROWS
    glyphs = []
    fold_default = fold_default or {}
    for key, names, advance in font_ligatures(font, cap, features):
        contours, offset = [], 0
        for name in names:
            for c in decompose(font, name, tol):
                contours.append([(x + offset, y) for x, y in c])
            offset += hmtx[name][0]
        token_key = "".join(token(ord(fold_default.get(ch, ch))) for ch in key)
        glyphs.append(Glyph(token_key, key, -1, spans(contours, upem),
                            round(advance * REF_ROWS / upem, 4), src, True))
    return glyphs


class Glyph:
    __slots__ = ("key", "char", "cp", "runs", "adv", "src", "lig")

    def __init__(self, key: str, char: str, cp: int, runs, adv: int, src: int, lig: bool = False):
        self.key, self.char, self.cp = key, char, cp
        self.runs, self.adv, self.src, self.lig = runs, adv, src, lig


def build(fonts, cps: list[int], src_offset: int = 0) -> list[Glyph]:
    """Every code point drawn by the first font in the chain that has it."""
    glyphs = []
    for cp in cps:
        char = chr(cp)
        for which, font in enumerate(fonts):
            cmap = font.getBestCmap()
            name = cmap.get(cp)
            if name is None:
                continue
            upem = font["head"].unitsPerEm
            tol_font = TOL * upem / REF_ROWS
            runs = spans(decompose(font, name, tol_font), upem)
            adv = round(font["hmtx"][name][0] * REF_ROWS / upem, 4)
            glyphs.append(Glyph(token(cp), char, cp, runs, adv, which + src_offset))
            break
    return glyphs


def cap_height(font) -> float:
    """The capital's ink height, in reference rows, which is how a caller that
    sizes text by its capitals converts a size into an em."""
    upem = font["head"].unitsPerEm
    os2 = font.get("OS/2")
    units = getattr(os2, "sCapHeight", 0) if os2 else 0
    if not units:
        # No `OS/2`, or one that does not say: measure an `H`, which is what a
        # cap height is.
        from fontTools.pens.boundsPen import BoundsPen

        name = font.getBestCmap().get(ord("H"))
        if name is not None:
            pen = BoundsPen(font.getGlyphSet())
            font.getGlyphSet()[name].draw(pen)
            units = pen.bounds[3] if pen.bounds else 0
    return round(units * REF_ROWS / upem, 4)


# ------------------------------------------------------------------- output --


def rav_string(s: str) -> str:
    """A raven string literal for any key: every character as `\\u{…}`."""
    return '"' + "".join(f"\\u{{{ord(ch):04X}}}" for ch in s) + '"'


def wrap(items: list[str], width: int = 108, indent: int = 4) -> str:
    pad = " " * indent
    lines, line = [], pad
    for i, item in enumerate(items):
        piece = item + ("," if i + 1 < len(items) else "")
        if line.strip() and len(line) + len(piece) > width:
            lines.append(line.rstrip())
            line = pad
        line += piece + " "
    if line.strip():
        lines.append(line.rstrip())
    return "\n".join(lines)


def wrap_numbers(values, width: int = 108, indent: int = 4) -> str:
    pad = " " * indent
    lines, line = [], pad
    for v in values:
        piece = str(v) + ","
        if line.strip() and len(line) + len(piece) > width:
            lines.append(line.rstrip())
            line = pad
        line += piece + " "
    if line.strip():
        lines.append(line.rstrip())
    if lines:
        last = lines[-1]
        if last.endswith(","):
            lines[-1] = last[:-1]
    return "\n".join(lines)


def emit(glyphs: list[Glyph], path: Path, name: str, cap: float, cps: list[int],
         fold_chars: list[str], fold_at: list[int], cap_chars: list[str],
         cap_at: list[int], lig: bool) -> None:
    chars = [g.key for g in glyphs]
    ats, counts, advs, flat = [], [], [], []
    cursor = 0
    for g in glyphs:
        ats.append(cursor + 1)
        counts.append(len(g.runs))
        advs.append(g.adv)
        for row, a, b in g.runs:
            flat.extend((row, a, b))
        cursor += 3 * len(g.runs)

    for i, g in enumerate(glyphs):
        got = [
            tuple(flat[ats[i] - 1 + 3 * k: ats[i] + 2 + 3 * k])
            for k in range(counts[i])
        ]
        assert got == g.runs, f"{g.char!r} does not come back out of font_run"

    total = sum(counts)
    body = f"""// {name}'s outlines, as the pen spans the engine draws them.
// Generated by font2vm.py -- do not edit it by hand.
//
// {len(glyphs)} glyphs, {total} runs. One unit is one scan row, {REF_ROWS} to the
// em, so drawing at size S scales every span by S/FONT_ROWS.
//
// `font_chars` is the canonical key of every code point the configured fonts
// map: the letter `g` and seven decimal digits. Keys are plain ASCII, so
// Scratch's case folding and numeric comparison cannot merge or reorder them.
// `font_fold_chars` / `font_fold_at` map raw text to the default code point of
// its case-folding group, in Scratch's comparison order. `font_cap_chars` /
// `font_cap_at` map a `\\c` alias to the group's capital variant.
//
// Two or more canonical keys in one row are an optional ligature.

/// Scan rows to the em: what a text size is divided by to get the scale.
pub const FONT_ROWS: num = {REF_ROWS};

/// The capital's ink height in the same units.
pub const FONT_CAP: num = {cap};

/// 1 when this table carries ligatures, 0 otherwise.
pub const FONT_LIG: num = {1 if lig else 0};

/// Canonical code-point key of every glyph, in Scratch's comparison order.
pub let font_chars: list<str> = [
{wrap([f'"{c}"' for c in chars])}
];

/// Raw text defaults, sorted the way Scratch compares their lowercased forms.
pub let font_fold_chars: list<str> = [
{wrap([rav_string(c) for c in fold_chars])}
];

/// The primary row each `font_fold_chars` entry resolves to.
pub let font_fold_at: list<num> = [
{wrap_numbers(fold_at)}
];

/// Raw characters whose `\\c` alias has a capital variant.
pub let font_cap_chars: list<str> = [
{wrap([rav_string(c) for c in cap_chars])}
];

/// The primary row each `font_cap_chars` entry resolves to.
pub let font_cap_at: list<num> = [
{wrap_numbers(cap_at)}
];

/// Where a glyph's runs start in `font_run`, and how many there are.
pub let font_at: list<num> = [
{wrap_numbers(ats)}
];
pub let font_runs: list<num> = [
{wrap_numbers(counts)}
];

/// How far the pen moves after a glyph, in the same units.
pub let font_adv: list<num> = [
{wrap_numbers(advs)}
];

/// Three numbers a run: its scan row, the first column of its ink, and the
/// column past the last one.
pub let font_run: list<num> = [
{wrap_numbers(flat)}
];
"""
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(body, encoding="utf-8", newline="\n")
    print(f"wrote {path} ({path.stat().st_size / 1e6:.1f} MB)")


# ------------------------------------------------------------- self-check --


def self_check(glyphs: list[Glyph], cps: list[int], fold_chars: list[str],
               fold_at: list[int], cap_chars: list[str], cap_at: list[int]) -> None:
    """Fail loudly if the tables the engine reads could not be read."""
    for g in glyphs:
        assert g.adv >= 0, f"{g.char!r} has a negative advance"
        row_seen, col = None, 0
        for row, a, b in g.runs:
            assert b > a, f"{g.char!r} row {row} is empty"
            assert row_seen is None or row >= row_seen, f"{g.char!r} rows go back"
            if row != row_seen:
                col = a
            assert a >= col, f"{g.char!r} row {row} is out of column order"
            row_seen, col = row, b

    keys = [g.key for g in glyphs]
    assert keys == sorted(keys, key=sort_key), "the keys are not in Scratch's comparison order"
    assert len(set(keys)) == len(keys), "two glyphs share a key"
    single = [g for g in glyphs if not g.lig]
    assert len(single) == len(cps), "the table does not have one row per code point"
    for g in single:
        assert g.key == token(g.cp) and g.char == chr(g.cp)
    assert [g.cp for g in single] == cps, "primary rows are not in code-point order"
    assert len(set(cps)) == len(cps)
    for row in list(fold_at) + list(cap_at):
        assert 1 <= row <= len(glyphs), f"alias points at row {row} of {len(glyphs)}"
        assert not glyphs[row - 1].lig, f"alias points at ligature row {row}"
    folded = [c.lower() for c in fold_chars]
    assert folded == sorted(folded, key=lambda s: s.encode("utf-16-be")), "fold aliases are not sorted"
    assert len(set(folded)) == len(folded), "two fold aliases collide"

    by_char = {g.char: g for g in single}
    o = by_char.get("o")
    assert o is not None, "no `o` in the table"
    mid = o.runs[len(o.runs) // 2][0]
    assert len([r for r in o.runs if r[0] == mid]) == 2, "`o` has no hole"


def shape_check(glyphs, sources, sample: str) -> int:
    """The tables against a rasteriser that has nothing to do with them.

    The scanline converter is the part of the tool that could be quietly wrong
    -- a winding rule, a half-pixel, a scale -- and every structural check would
    still pass. So a sample of glyphs is rasterised twice: once from the runs,
    as the pen would fill them, and once by FreeType through PIL, which knows
    nothing about this file. The overlap says whether they are the same shape.
    """
    from PIL import Image, ImageDraw

    pil = [pil_font(sources, i, REF_ROWS) for i in range(len(sources))]
    by_key = {g.char: g for g in glyphs if not g.lig}
    worst, total, scored = (1.0, ""), 0.0, 0

    for ch in sample:
        g = by_key.get(ch)
        if g is None or not g.runs:
            continue
        x0 = min(r[1] for r in g.runs) - 2
        x1 = max(r[2] for r in g.runs) + 2
        y0 = min(r[0] for r in g.runs) - 2
        y1 = max(r[0] for r in g.runs) + 3
        w, h = x1 - x0, y1 - y0
        ours = Image.new("L", (w, h), 0)
        draw = ImageDraw.Draw(ours)
        for row, a, b in g.runs:
            draw.rectangle([a - x0, y1 - row - 1, b - x0 - 1, y1 - row - 1], fill=255)

        theirs = Image.new("L", (w, h), 0)
        # `ls` is the left of the baseline, which is the frame the runs are in.
        ImageDraw.Draw(theirs).text((-x0, y1), ch, font=pil[g.src], fill=255, anchor="ls")
        theirs = theirs.point(lambda v: 255 if v >= 128 else 0)

        mine, font_side = ours.tobytes(), theirs.tobytes()
        both = sum(1 for p, q in zip(mine, font_side) if p and q)
        either = sum(1 for p, q in zip(mine, font_side) if p or q)
        iou = both / either if either else 1.0
        total += iou
        scored += 1
        if iou < worst[0]:
            worst = (iou, ch)

    print(f"  shapes: mean overlap {total / max(scored, 1):.3f} over {scored} glyphs, "
          f"worst {worst[0]:.3f} {worst[1]!r}")
    # A thin bar -- a hyphen, an underscore, a CJK horizontal -- is three or four
    # rows tall, and FreeType's hinting puts it on a row the pixel-centre rule
    # here does not pick, which costs a quarter of a shape that small. Anything
    # actually wrong with the converter drops far below this.
    return 0 if worst[0] >= 0.65 else 1


# --------------------------------------------------------------- the page --

STAGE_W, STAGE_H = 480, 360  # Scratch's stage, which is also the pen layer


def rav_decode(literal: str) -> str:
    """A raven string literal's value: the escapes the lexer reads."""
    out, i = "", 0
    while i < len(literal):
        if literal[i] == "\\":
            n = literal[i + 1]
            if n == "u":
                end = literal.index("}", i + 3)
                out += chr(int(literal[i + 3:end], 16))
                i = end + 1
            else:
                out += {"n": "\n", "r": "\r", "t": "\t", '"': '"', "\\": "\\",
                        "0": "\0", "{": "{", "}": "}"}[n]
                i += 2
        else:
            out += literal[i]
            i += 1
    return out


def engine_lig_max(engine_path: Path) -> int:
    """How far the engine looks for a ligature, read from the engine itself.

    The generator reads this rather than holding a number of its own, so the
    longest key it writes is the longest key the reader will look for.
    """
    try:
        text = engine_path.read_text(encoding="utf-8")
    except OSError:
        return DEFAULT_LIG_MAX
    m = re.search(r"pub const PF_LIG_MAX: num = (\d+);", text)
    return int(m.group(1)) if m else DEFAULT_LIG_MAX


def read_layout(engine_path: Path, lay_path: Path) -> dict:
    """What the project says the page is, read from the project.

    The two files between them: the engine owns the leading and the box, because
    they are what it draws with, and the page owns where the block starts and how
    big it is, because that is what a project chooses.
    """
    engine = engine_path.read_text(encoding="utf-8")
    src = lay_path.read_text(encoding="utf-8")

    def num(text, pattern, what, where):
        m = re.search(pattern, text)
        if not m:
            raise SystemExit(f"{where} has no {what}")
        return float(m.group(1))

    return {
        "left": num(src, r"const LEFT: num = ([\d.eE+-]+);", "LEFT", lay_path.name),
        "top": num(src, r"const TOP: num = ([\d.eE+-]+);", "TOP", lay_path.name),
        "cap": num(src, r"const CAP: num = ([\d.eE+-]+);", "CAP", lay_path.name),
        "size": num(src, r"(?:var|let) size: num = ([\d.eE+-]+);", "size", lay_path.name),
        "limit": num(src, r"(?:var|let) limit: num = ([\d.eE+-]+);", "limit", lay_path.name),
        "ink": re.search(r'(?:var|let) ink: str = "([^"]*)";', src).group(1),
        "text": rav_decode(re.search(r'(?:var|let) text: str = "(.*)";', src).group(1)),
        "lead": num(engine, r"const PF_LEAD: num = ([\d.eE+-]+);", "PF_LEAD", engine_path.name),
        "edge_x": num(engine, r"const PF_EDGE_X: num = ([\d.eE+-]+);", "PF_EDGE_X", engine_path.name),
        "edge_y": num(engine, r"const PF_EDGE_Y: num = ([\d.eE+-]+);", "PF_EDGE_Y", engine_path.name),
        "lig_max": engine_lig_max(engine_path),
    }


def layout_page(glyphs, text: str, lay: dict):
    """Where every glyph of the page goes, by the rules `draw_text` uses."""
    primary = {g.cp: g for g in glyphs if not g.lig}
    ligs = {g.key: g for g in glyphs if g.lig}
    groups = fold_groups(sorted(primary))
    fold_map, cap_map = {}, {}
    for key, members in groups.items():
        members.sort()
        default = next((cp for cp in members if chr(cp).lower() == chr(cp)), members[0])
        fold_map[key] = primary[default]
        caps = [cp for cp in members if cp != default]
        if caps:
            cap_map[key] = primary[min(caps)]

    def fold_glyph(ch: str):
        return fold_map.get(ch.lower())

    def cap_glyph(ch: str):
        g = cap_map.get(ch.lower())
        return g if g is not None else fold_glyph(ch)

    def raw_glyph(ch: str):
        if len(ch) == 1 and "A" <= ch <= "Z":
            g = cap_map.get(ch.lower())
            if g is not None:
                return g
        return fold_glyph(ch)

    def hex_cp(digits: str) -> int:
        if not 1 <= len(digits) <= 6 or any(c not in "0123456789abcdefABCDEF" for c in digits):
            return -1
        cp = int(digits, 16)
        if cp > 0x10FFFF or 0xD800 <= cp <= 0xDFFF:
            return -1
        return cp

    scale = lay["size"] / REF_ROWS
    pen = max(1, math.ceil(scale))
    lead = lay["size"] * lay["lead"]
    left, limit = lay["left"], lay["limit"]
    px, py = left, lay["top"] - lay["size"] * lay["cap"]

    page = []
    i, n = 0, len(text)
    while i < n:
        c = text[i]
        step, show, no_search, newline = 1, True, False, False
        g = None
        if c in "\n\r":
            newline, show = True, False
            if c == "\r" and i + 1 < n and text[i + 1] == "\n":
                step = 2
        elif c == "\\":
            d = text[i + 1] if i + 1 < n else ""
            if d in "cC":
                x = text[i + 2] if i + 2 < n else ""
                if x == "":
                    g, step, no_search = fold_glyph("\\"), 1, True
                else:
                    g, step, no_search = cap_glyph(x), 2 + len(x), True
            elif d in "nN":
                newline, show, step = True, False, 2
            elif d == "\\":
                g, step, no_search = fold_glyph("\\"), 2, True
            elif d in "uU":
                if i + 2 < n and text[i + 2] == "{":
                    j = i + 3
                    while j < n and text[j] != "}":
                        j += 1
                    cp = hex_cp(text[i + 3:j]) if j < n and text[j] == "}" else -1
                    if cp >= 0:
                        g, step, no_search = primary.get(cp), j - i + 1, True
                    else:
                        g, step, no_search = fold_glyph("\\"), 1, True
                else:
                    g, step, no_search = fold_glyph("\\"), 1, True
            else:
                g, step, no_search = fold_glyph("\\"), 1, True
        else:
            g = raw_glyph(c)
        if newline:
            px, py = left, py - lead
        elif show:
            # The longest ligature that starts here wins, matching draw_text.
            if not no_search and g is not None and ligs and lay.get("lig_max", 1) > 1:
                best, best_step = None, step
                cand, k, pos = g.key, 1, i + step
                while k < lay["lig_max"] and pos < n:
                    d = text[pos]
                    if d in "\\\n\r":
                        break
                    fg = raw_glyph(d)
                    if fg is None:
                        break
                    cand += fg.key
                    k += 1
                    pos += len(d)
                    if k > 1 and cand in ligs:
                        best, best_step = ligs[cand], pos - i
                if best is not None:
                    g, step = best, best_step
            adv = g.adv * scale if g is not None else lay["size"] / 2
            if limit > 0 and px > left and px + adv > left + limit:
                px, py = left, py - lead
            if g is not None:
                page.append((g, px, py))
            px += adv
        i += step
    return page, scale, pen

def blank_canvas() -> bytearray:
    return bytearray(STAGE_W * STAGE_H)


def stamp_run(mask: bytearray, x0: float, x1: float, y: float, pen: float) -> None:
    """One pen stroke onto the stage: a capsule of diameter `pen`, round caps.

    This is the whole pen. Scratch's renderer draws a line of `penAttributes`
    diameter between two points and the ends are round, so the ink of a stroke
    is every pixel whose centre is within `pen / 2` of the segment -- the same
    rule for a run of a glyph as for a line a reader drew by hand.
    """
    r = pen / 2
    ix0 = max(0, math.floor(x0 + STAGE_W / 2 - r - 1))
    ix1 = min(STAGE_W - 1, math.ceil(x1 + STAGE_W / 2 + r + 1))
    iy0 = max(0, math.floor(STAGE_H / 2 - y - r - 1))
    iy1 = min(STAGE_H - 1, math.ceil(STAGE_H / 2 - y + r + 1))
    for iy in range(iy0, iy1 + 1):
        dy = (STAGE_H / 2 - (iy + 0.5)) - y
        row = iy * STAGE_W
        for ix in range(ix0, ix1 + 1):
            dx = (ix + 0.5 - STAGE_W / 2) - min(max(ix + 0.5 - STAGE_W / 2, x0), x1)
            if dx * dx + dy * dy <= r * r:
                mask[row + ix] = 255


def render_tables(page, scale: float, pen: float) -> bytearray:
    """The page as the project draws it: the runs of `font.rav`, as pen lines."""
    mask = blank_canvas()
    for g, px, py in page:
        for row, a, b in g.runs:
            y = py + (row + 0.5) * scale
            x0 = px + a * scale + pen / 2
            x1 = px + b * scale - pen / 2
            if x1 <= x0:
                x0 = x1 = px + (a + b) * scale / 2
                x1 = x0 + 0.05
            stamp_run(mask, x0, x1, y, pen)
    return mask


def pil_font(sources, src: int, size: float):
    """A source as a PIL font at a size, on the axes the tables were built from."""
    from PIL import ImageFont

    path, index, axes = sources[src]
    font = ImageFont.truetype(path, int(round(size)), index=index)
    if axes:
        font.set_variation_by_axes(axes)
    return font


def render_freetype(page, sources, size: float) -> bytearray:
    """The page as the font itself draws it, which shares no code with above."""
    from PIL import Image, ImageDraw

    cache: dict[tuple[int, int], object] = {}

    def face(src: int):
        key = (src, int(round(size)))
        if key not in cache:
            cache[key] = pil_font(sources, src, size)
        return cache[key]

    img = Image.new("L", (STAGE_W, STAGE_H), 0)
    draw = ImageDraw.Draw(img)
    for g, px, py in page:
        # `ls` is the left of the baseline: the pen's own origin.
        draw.text((px + STAGE_W / 2, STAGE_H / 2 - py), g.char, font=face(g.src),
                  fill=255, anchor="ls")
    return bytearray(img.point(lambda v: 255 if v >= 128 else 0).tobytes())


def covered(a: bytearray, b: bytearray, within: int = 1) -> float:
    """How much of `a`'s ink has `b`'s ink within `within` pixels of it.

    A plain overlap is the wrong measure for a pen against FreeType: the pen is
    a hard capsule and FreeType anti-aliases and hints, so a stroke the font puts
    on one row and the pen puts on the next counts as two mistakes out of three
    on a thin bar, and the number says nothing. What does say something is
    whether each is where the other is, to within the pixel a different
    rasteriser is allowed to disagree by.
    """
    total = hits = 0
    for i, v in enumerate(a):
        if not v:
            continue
        total += 1
        x, y = i % STAGE_W, i // STAGE_W
        for dy in range(-within, within + 1):
            yy = y + dy
            if not 0 <= yy < STAGE_H:
                continue
            for dx in range(-within, within + 1):
                xx = x + dx
                if 0 <= xx < STAGE_W and b[yy * STAGE_W + xx]:
                    hits += 1
                    break
            else:
                continue
            break
    return hits / total if total else 1.0


def write_png(mask: bytearray, path: Path) -> None:
    from PIL import Image

    Image.frombytes("L", (STAGE_W, STAGE_H), bytes(mask)).save(path)


def stage_check(glyphs, sources, text: str, lay: dict, prefix: Path) -> int:
    """The page, twice: the tables as pen lines, and the font through FreeType.

    This is the check that has to pass before raven is built at all. It cannot
    see the compiler or the VM, and it is not meant to: it answers whether the
    tables and the layout put a page of text where the font says it goes, at the
    size and the wrapping the project will use. If the two pictures disagree,
    nothing downstream can be right.
    """
    page, scale, pen = layout_page(glyphs, text, lay)
    # A ligature cannot go through FreeType: PIL has no shaper here, so drawing
    # the characters it stands for would draw them apart. The page's other ink
    # is the comparison and the ligatures are reported instead, which is honest
    # about what this check does and does not see.
    plain = [e for e in page if not e[0].lig]
    ours = render_tables(page, scale, pen)
    theirs = render_freetype(plain, sources, lay["size"])
    ours_plain = render_tables(plain, scale, pen)
    mine = covered(ours_plain, theirs)
    font_side = covered(theirs, ours_plain)

    # What the page asks of the pen, against the box Scratch will let it move
    # inside. This is the measurement that has to come first: a run past the edge
    # is not clipped by Scratch, it is *moved*, so a page that leaves the box is
    # not a page with its edge shaved off, it is a page drawn in the wrong place,
    # and no amount of getting the glyphs right survives it.
    xs, ys = [], []
    for g, px, py in page:
        for row, a, b in g.runs:
            xs += (px + a * scale + pen / 2, px + b * scale - pen / 2)
            ys.append(py + (row + 0.5) * scale)
    inside = all(-lay["edge_x"] - pen / 2 <= v <= lay["edge_x"] + pen / 2 for v in xs) \
        and all(-lay["edge_y"] - pen / 2 <= v <= lay["edge_y"] + pen / 2 for v in ys)

    prefix.parent.mkdir(parents=True, exist_ok=True)
    write_png(ours, prefix.with_name(prefix.name + "-tables.png"))
    write_png(theirs, prefix.with_name(prefix.name + "-freetype.png"))
    # The raw one is what a VM check compares its own stage against.
    prefix.with_name(prefix.name + ".gray").write_bytes(bytes(ours))

    ink = sum(1 for v in ours if v)
    print(f"  page: {len(page)} glyphs, {ink} inked pixels at size {lay['size']:g}")
    if len(plain) != len(page):
        print(f"  page: {len(page) - len(plain)} of them ligatures, which the "
              f"FreeType side below does not draw")
    print(f"  page: ink x {min(xs):.1f}..{max(xs):.1f}, y {min(ys):.1f}..{max(ys):.1f} "
          f"in a box of +/-{lay['edge_x']:g} by +/-{lay['edge_y']:g}")
    print(f"  page: tables against FreeType, {mine:.3f} of the pen's ink on the "
          f"font's, {font_side:.3f} of the font's on the pen's, within a pixel")
    if not inside:
        print("  page: THE PAGE LEAVES THE BOX -- Scratch would move the sprite "
              "back and smear the ink")
    return 0 if inside and min(mine, font_side) >= 0.97 else 1


def preview(glyphs, text: str, size: float, lay: dict, path: Path) -> None:
    """The whole page as the project draws it, at the project's own layout."""
    lay = dict(lay)
    lay["size"] = float(size)
    page, scale, pen = layout_page(glyphs, text, lay)
    write_png(render_tables(page, scale, pen), path)
    print(f"wrote {path} ({STAGE_W}x{STAGE_H})")


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--project", metavar="DIR",
                    help="the raven project whose src/penfont receives font.rav and engine.rav")
    ap.add_argument("--out", metavar="DIR",
                    help="the module directory to install into (default src/penfont)")
    ap.add_argument("--lay", metavar="FILE",
                    help="a raven file holding the page layout, for --stats/--stage/--preview")
    ap.add_argument("--engine", default=str(ENGINE), metavar="FILE",
                    help="the engine module to copy in and read constants from")
    ap.add_argument("--set", default="maple", choices=sorted(SETS),
                    help="which font set to build the tables from")
    ap.add_argument("--fonts", metavar="PATH[:FACE],...",
                    help="the whole font chain, in place of the set's own")
    ap.add_argument("--font", help="a first font, in place of the set's own")
    ap.add_argument("--face", type=int, default=0)
    ap.add_argument("--instance", metavar="TAG=VAL,...",
                    help="a variable font pinned to a point on its axes, e.g. wght=700")
    ap.add_argument("--axes", action="store_true",
                    help="print the axes and named instances of the fonts, and write nothing")
    ap.add_argument("--ligatures", action="store_true",
                    help="add the font's own ligatures as canonical token sequences")
    ap.add_argument("--features", metavar="TAG,...", default=",".join(LIG_FEATURES),
                    help="OpenType features that carry ligatures (default %(default)s)")
    ap.add_argument("--name", help="what to call the font in the generated header")
    ap.add_argument("--stats", action="store_true",
                    help="check a sample of glyphs against FreeType, and write nothing")
    ap.add_argument("--stage", metavar="PREFIX",
                    help="render the project's own page and check it against FreeType")
    ap.add_argument("--preview", metavar="PNG",
                    help="draw the project's own page from the runs")
    ap.add_argument("--size", type=float, default=None, help="override the page's size")
    args = ap.parse_args()

    features = tuple(f.strip() for f in args.features.split(",") if f.strip())
    location: dict[str, float] = {}
    if args.instance:
        for part in args.instance.split(","):
            if "=" not in part:
                raise SystemExit(f"--instance wants TAG=VALUE, not {part!r}")
            tag, value = part.split("=", 1)
            location[tag.strip()] = float(value)

    project = Path(args.project) if args.project else None
    out = Path(args.out) if args.out else (project / DEFAULT_OUT if project else DEFAULT_OUT)
    lay_path = Path(args.lay) if args.lay else (
        project / DEFAULT_LAY if project else DEFAULT_LAY)

    chosen = SETS[args.set]
    if args.fonts:
        chain = []
        for part in args.fonts.split(","):
            m = re.fullmatch(r"(.*):(\d+)", part.strip())
            chain.append((m.group(1), int(m.group(2))) if m else (part.strip(), 0))
    else:
        chain = list(chosen["fonts"])
        if args.font:
            chain[0] = (args.font, args.face)

    fonts, sources = [], []
    for path, face in chain:
        font = load_font(path, face)
        sources.append((path, face, variation_axes(font, location)))
        fonts.append(font)
    if args.axes:
        for font in fonts:
            describe_axes(font)
        return 0
    if location:
        fonts = [instantiate(font, location) for font in fonts]
    cmaps = [f.getBestCmap() for f in fonts]

    cps = inventory(cmaps)
    fold_chars, fold_tokens, cap_chars, cap_tokens, fold_default = alias_tables(cps)
    glyphs = build(fonts, cps)

    lig_count = 0
    if args.ligatures:
        lig_max = engine_lig_max(Path(args.engine))
        ligs = build_ligatures(fonts[0], lig_max, features, fold_default, 0)
        glyphs += ligs
        glyphs.sort(key=lambda g: sort_key(g.key))
        lig_count = len(ligs)

    row = {g.key: i + 1 for i, g in enumerate(glyphs)}
    fold_at = [row[t] for t in fold_tokens]
    cap_at = [row[t] for t in cap_tokens]

    runs = sum(len(g.runs) for g in glyphs)
    blank = sum(1 for g in glyphs if not g.runs)
    print(f"{args.name or args.set}: {len(fonts)} fonts, {len(glyphs)} glyphs, {runs} runs")
    print(f"  {len(cps)} code points, {len(fold_chars)} folded aliases, {len(cap_chars)} capital aliases")
    if lig_count:
        longest = max(len(g.char) for g in glyphs if g.lig)
        print(f"  {lig_count} ligatures, the longest sequence {longest} characters")
    print(f"  {blank} glyphs draw nothing (spaces and the like)")

    self_check(glyphs, cps, fold_chars, fold_at, cap_chars, cap_at)
    engine_path = Path(args.engine)
    if args.preview:
        lay = read_layout(engine_path, lay_path)
        preview(glyphs, lay["text"], args.size if args.size is not None else lay["size"], lay, Path(args.preview))
    if args.stats:
        sample = (
            "AaBbGgOoQqRrSsWwXxZz0123456789"
            ".,;:!?()[]{}\"'+-=*/\\%@&#$~^_|<> "
            "的一二三四十口日回国凹凸日月水火山人入八力刀又子女子小"
            "國語漢字臺灣龍鳳"
            "ぁあいうえおアイウエオ"
            "가나다라마바사"
            "←↑→↓∞≠≤≥★☆①②③"
        )
        return shape_check(glyphs, sources, sample)
    if args.stage:
        lay = read_layout(engine_path, lay_path)
        if args.size is not None:
            lay["size"] = args.size
        return stage_check(glyphs, sources, lay["text"], lay, Path(args.stage))

    emit(glyphs, out / "font.rav", args.name or args.set, cap_height(fonts[0]),
         cps, fold_chars, fold_at, cap_chars, cap_at, bool(lig_count))
    (out / "engine.rav").parent.mkdir(parents=True, exist_ok=True)
    (out / "engine.rav").write_text(engine_path.read_text(encoding="utf-8"),
                                    encoding="utf-8", newline="\n")
    print(f"wrote {out / 'engine.rav'}")
    case_out = out.parent / "case"
    case_out.mkdir(parents=True, exist_ok=True)
    (case_out / "engine.rav").write_text((CASE / "engine.rav").read_text(encoding="utf-8"),
                                         encoding="utf-8", newline="\n")
    print(f"wrote {case_out / 'engine.rav'}")
    assets = project if project is not None else (out.parent.parent if out.parent.name == "src" else out.parent)
    (assets / "assets").mkdir(parents=True, exist_ok=True)
    (assets / "assets" / "cs_blank.svg").write_bytes((CASE / "blank.svg").read_bytes())
    print(f"wrote {assets / 'assets' / 'cs_blank.svg'}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
