#!/usr/bin/env python3
"""Documents for the office rig: makes them, and reads back what a saved one
holds. Python's standard library only.

    docs.py make DIR        write the Microsoft and OpenDocument samples to DIR
    docs.py read FILE       print {"text", "comments", "changes"} as JSON

Every sample holds the words KEEPSAKE and, where the format has them, one
comment and one tracked insertion and deletion, so a save that drops one of
them shows.
"""
import json, re, sys, zipfile
from html import unescape
from pathlib import Path

KEEP = "KEEPSAKE paragraph written before the editor opened it"
COMMENT = "Is this paragraph still right"
INSERTED = "inserted-by-Priya"
DELETED = "deleted-by-Priya"
XML = '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n'
CT = "application/vnd.openxmlformats-officedocument."
REL = "http://schemas.openxmlformats.org/officeDocument/2006/relationships"
PKG = "http://schemas.openxmlformats.org/package/2006"


def rels(*items):
    body = "".join(f'<Relationship Id="{i}" Type="{REL}/{t}" Target="{to}"/>' for i, t, to in items)
    return f'{XML}<Relationships xmlns="{PKG}/relationships">{body}</Relationships>'


def types(**parts):
    body = "".join(f'<Override PartName="/{p}" ContentType="{CT}{t}+xml"/>' for p, t in parts.items())
    return (f'{XML}<Types xmlns="{PKG}/content-types"><Default Extension="rels" '
            f'ContentType="application/vnd.openxmlformats-package.relationships+xml"/>'
            f'<Default Extension="xml" ContentType="application/xml"/>{body}</Types>')


def pack(path, files, stored=()):
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as z:
        for name, text in files:
            z.writestr(name, text, zipfile.ZIP_STORED if name in stored else None)


def docx(path):
    w = "http://schemas.openxmlformats.org/wordprocessingml/2006/main"
    by = 'w:author="Priya" w:date="2026-01-02T03:04:05Z"'
    doc = f"""{XML}<w:document xmlns:w="{w}"><w:body>
<w:p><w:commentRangeStart w:id="0"/><w:r><w:t>{KEEP}</w:t></w:r><w:commentRangeEnd w:id="0"/><w:r><w:commentReference w:id="0"/></w:r></w:p>
<w:p><w:r><w:t xml:space="preserve">Changed: </w:t></w:r><w:ins w:id="1" {by}><w:r><w:t>{INSERTED}</w:t></w:r></w:ins><w:del w:id="2" {by}><w:r><w:delText>{DELETED}</w:delText></w:r></w:del></w:p>
<w:sectPr><w:pgSz w:w="11906" w:h="16838"/><w:pgMar w:top="1134" w:right="1134" w:bottom="1134" w:left="1134" w:header="709" w:footer="709" w:gutter="0"/></w:sectPr>
</w:body></w:document>"""
    comments = f"""{XML}<w:comments xmlns:w="{w}"><w:comment w:id="0" {by} w:initials="P"><w:p><w:r><w:t>{COMMENT}</w:t></w:r></w:p></w:comment></w:comments>"""
    pack(path, [
        ("[Content_Types].xml", types(**{
            "word/document.xml": "wordprocessingml.document.main",
            "word/comments.xml": "wordprocessingml.comments"})),
        ("_rels/.rels", rels(("rId1", "officeDocument", "word/document.xml"))),
        ("word/document.xml", doc),
        ("word/_rels/document.xml.rels", rels(("rId1", "comments", "comments.xml"))),
        ("word/comments.xml", comments)])


def xlsx(path):
    s = "http://schemas.openxmlformats.org/spreadsheetml/2006/main"
    sheet = f"""{XML}<worksheet xmlns="{s}" xmlns:r="{REL}"><sheetData>
<row r="3"><c r="B3" t="inlineStr"><is><t>{KEEP}</t></is></c><c r="C3"><v>40</v></c><c r="D3"><v>2</v></c><c r="E3"><f>SUM(C3:D3)</f><v>42</v></c></row>
</sheetData><legacyDrawing r:id="rId2"/></worksheet>"""
    comments = f"""{XML}<comments xmlns="{s}"><authors><author>Priya</author></authors><commentList><comment ref="B3" authorId="0"><text><r><t>{COMMENT}</t></r></text></comment></commentList></comments>"""
    vml = """<xml xmlns:v="urn:schemas-microsoft-com:vml" xmlns:o="urn:schemas-microsoft-com:office:office" xmlns:x="urn:schemas-microsoft-com:office:excel"><v:shapetype id="_x0000_t202" coordsize="21600,21600" o:spt="202" path="m,l,21600r21600,l21600,xe"/><v:shape id="_x0000_s1025" type="#_x0000_t202" style="position:absolute;visibility:hidden;width:108pt;height:59pt" o:insetmode="auto"><x:ClientData ObjectType="Note"><x:Anchor>3, 15, 1, 2, 5, 15, 5, 1</x:Anchor><x:AutoFill>False</x:AutoFill><x:Row>2</x:Row><x:Column>1</x:Column></x:ClientData></v:shape></xml>"""
    content = types(**{
        "xl/workbook.xml": "spreadsheetml.sheet.main",
        "xl/worksheets/sheet1.xml": "spreadsheetml.worksheet",
        "xl/comments1.xml": "spreadsheetml.comments"}).replace(
        '<Default Extension="xml"',
        f'<Default Extension="vml" ContentType="{CT}vmlDrawing"/><Default Extension="xml"')
    pack(path, [
        ("[Content_Types].xml", content),
        ("_rels/.rels", rels(("rId1", "officeDocument", "xl/workbook.xml"))),
        ("xl/workbook.xml", f'{XML}<workbook xmlns="{s}" xmlns:r="{REL}"><sheets><sheet name="Budget" sheetId="1" r:id="rId1"/></sheets></workbook>'),
        ("xl/_rels/workbook.xml.rels", rels(("rId1", "worksheet", "worksheets/sheet1.xml"))),
        ("xl/worksheets/sheet1.xml", sheet),
        ("xl/worksheets/_rels/sheet1.xml.rels", rels(("rId1", "comments", "../comments1.xml"), ("rId2", "vmlDrawing", "../drawings/vmlDrawing1.vml"))),
        ("xl/comments1.xml", comments),
        ("xl/drawings/vmlDrawing1.vml", vml)])


OFFICE = "urn:oasis:names:tc:opendocument:xmlns:"
NS = " ".join(f'xmlns:{k}="{OFFICE}{v}:1.0"' for k, v in {
    "office": "office", "text": "text", "table": "table", "draw": "drawing", "style": "style",
    "presentation": "presentation"}.items())
NS += (f' xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:of="{OFFICE}of:1.2" '
       f'xmlns:svg="{OFFICE}svg-compatible:1.0" xmlns:fo="{OFFICE}xsl-fo-compatible:1.0" office:version="1.3"')
STAMP = "<dc:creator>Priya</dc:creator><dc:date>2026-01-02T03:04:05</dc:date>"
NOTE = f"{STAMP}<text:p>{COMMENT}</text:p>"


def odf(path, kind, body, styles="", master=""):
    mime = f"application/vnd.oasis.opendocument.{kind}"
    files = [
        ("mimetype", mime),
        ("content.xml", f'<?xml version="1.0" encoding="UTF-8"?><office:document-content {NS}>{styles}<office:body>{body}</office:body></office:document-content>'),
        ("META-INF/manifest.xml", f'<?xml version="1.0" encoding="UTF-8"?><manifest:manifest xmlns:manifest="{OFFICE}manifest:1.0" manifest:version="1.3"><manifest:file-entry manifest:full-path="/" manifest:media-type="{mime}"/><manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/>' + ('<manifest:file-entry manifest:full-path="styles.xml" manifest:media-type="text/xml"/>' if master else "") + "</manifest:manifest>")]
    if master:
        files.append(("styles.xml", f'<?xml version="1.0" encoding="UTF-8"?><office:document-styles {NS}>{master}</office:document-styles>'))
    pack(path, files, stored=("mimetype",))


def odt(path):
    odf(path, "text", f"""<office:text><text:tracked-changes text:track-changes="false">
<text:changed-region text:id="c1"><text:insertion><office:change-info>{STAMP}</office:change-info></text:insertion></text:changed-region>
<text:changed-region text:id="c2"><text:deletion><office:change-info>{STAMP}</office:change-info><text:p>{DELETED}</text:p></text:deletion></text:changed-region>
</text:tracked-changes>
<text:p>{KEEP}<office:annotation>{NOTE}</office:annotation></text:p>
<text:p>Changed: <text:change-start text:change-id="c1"/>{INSERTED}<text:change-end text:change-id="c1"/><text:change text:change-id="c2"/></text:p></office:text>""")


def ods(path):
    odf(path, "spreadsheet", f"""<office:spreadsheet><table:table table:name="Budget"><table:table-column table:number-columns-repeated="5"/>
<table:table-row table:number-rows-repeated="2"><table:table-cell table:number-columns-repeated="5"/></table:table-row>
<table:table-row><table:table-cell/><table:table-cell office:value-type="string"><office:annotation>{NOTE}</office:annotation><text:p>{KEEP}</text:p></table:table-cell>
<table:table-cell office:value-type="float" office:value="40"><text:p>40</text:p></table:table-cell><table:table-cell office:value-type="float" office:value="2"><text:p>2</text:p></table:table-cell>
<table:table-cell table:formula="of:=SUM([.C3:.D3])" office:value-type="float" office:value="42"><text:p>42</text:p></table:table-cell></table:table-row></table:table></office:spreadsheet>""")


def odp(path):
    odf(path, "presentation", f"""<office:presentation><draw:page draw:name="One" draw:master-page-name="Plain">
<draw:frame svg:x="2cm" svg:y="2cm" svg:width="22cm" svg:height="4cm"><draw:text-box><text:p>{KEEP}</text:p></draw:text-box></draw:frame>
<office:annotation svg:x="1cm" svg:y="1cm">{NOTE}</office:annotation></draw:page></office:presentation>""",
        master="""<office:automatic-styles><style:page-layout style:name="P"><style:page-layout-properties fo:page-width="28cm" fo:page-height="15.75cm"/></style:page-layout></office:automatic-styles><office:master-styles><style:master-page style:name="Plain" style:page-layout-name="P"/></office:master-styles>""")


def strip(xml):
    xml = re.sub(r"</(?:\w+:)?(?:p|c|row)>", "\n", xml)
    return re.sub(r"[ \t]*\n\s*", "\n", unescape(re.sub(r"<[^>]+>", "", xml))).strip()


def read(path):
    """What the file holds, whatever wrote it."""
    if not zipfile.is_zipfile(path):
        return {"text": Path(path).read_bytes().decode("utf-8", "replace"), "comments": "", "changes": {}}
    with zipfile.ZipFile(path) as z:
        parts = {n: z.read(n).decode("utf-8", "replace") for n in z.namelist() if n.endswith(".xml")}
    if "content.xml" in parts:
        xml = parts["content.xml"]
        notes = [m[0] for m in re.finditer(r"<(\w+):annotation[ >].*?</\1:annotation>", xml, re.S)]
        tracked = "".join(re.findall(r"<text:tracked-changes.*?</text:tracked-changes>", xml, re.S))
        body = xml
        for part in notes + [tracked]:
            if part:
                body = body.replace(part, "")
        changes = {"insertions": len(re.findall(r"<text:insertion", tracked)), "deletions": len(re.findall(r"<text:deletion", tracked))}
        return {"text": strip(body), "comments": strip(" ".join(notes)), "changes": changes}
    comments = " ".join(strip(x) for n, x in parts.items() if re.search(r"comments?/?[^/]*\.xml$", n, re.I) and "Authors" not in n)
    main = " \n".join(x for n, x in sorted(parts.items()) if re.match(r"(word/document|xl/sharedStrings|xl/worksheets/|ppt/slides/)", n))
    changes = {"insertions": len(re.findall(r"<w:ins ", main)), "deletions": len(re.findall(r"<w:del ", main))}
    return {"text": strip(re.sub(r"<w:delText.*?</w:delText>", "", main, flags=re.S)), "comments": comments, "changes": changes}


if __name__ == "__main__":
    if sys.argv[1] == "make":
        out = Path(sys.argv[2])
        out.mkdir(parents=True, exist_ok=True)
        for make in (docx, xlsx, odt, ods, odp):
            make(out / f"sample.{make.__name__}")
        (out / "sample.csv").write_text(f"item,cost\n{KEEP},42\n")
        (out / "sample.txt").write_text(f"{KEEP}\n")
        (out / "sample.rtf").write_text("{\\rtf1\\ansi " + KEEP + "\\par}\n")
    else:
        print(json.dumps(read(sys.argv[2])))
