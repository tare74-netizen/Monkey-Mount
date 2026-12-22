#!/usr/bin/env python3

from pathlib import Path
from html import escape
import re
import sys
import hashlib

ROOT = Path(__file__).resolve().parents[1]

SOURCE = ROOT / "CREDITS.md"

TARGETS = [
    ROOT / "monkey-mount/newui/monkey-kraken-home-uninstall-ready.html",
    ROOT / "monkey-mount/vendor/kraken-runtime/src/ui.html",
]

BEGIN = "<!-- MONKEY_GENERATED_CREDITS_BEGIN -->"
END = "<!-- MONKEY_GENERATED_CREDITS_END -->"

def require(condition, message):
    if not condition:
        raise RuntimeError(message)

def inline(text):
    text = escape(text)
    text = re.sub(
        r"\*\*(.+?)\*\*",
        r"<strong>\1</strong>",
        text
    )
    text = re.sub(
        r"(?<!\*)\*([^*]+)\*(?!\*)",
        r"<em>\1</em>",
        text
    )
    return text

def render_markdown(text):
    output = []
    paragraph = []
    items = []
    panel = False

    def flush_paragraph():
        if paragraph:
            output.append(
                "<p>" + inline(" ".join(paragraph)) + "</p>"
            )
            paragraph.clear()

    def flush_items():
        if items:
            output.append('<div class="about-stack">')

            for item in items:
                m = re.match(
                    r"\*\*(.+?)\*\*\s*(.*)",
                    item
                )

                if m:
                    title, description = m.groups()
                    description = description.lstrip(" —:")
                    output.append(
                        "<div><b>" + escape(title) +
                        "</b><p>" + inline(description) +
                        "</p></div>"
                    )
                else:
                    output.append(
                        "<div><p>" + inline(item) +
                        "</p></div>"
                    )

            output.append("</div>")
            items.clear()

    for raw in text.splitlines():
        line = raw.strip()

        if line.startswith("# "):
            continue

        if line.startswith("## "):
            flush_paragraph()
            flush_items()

            if panel:
                output.append("</div>")

            output.append(
                '<div class="panel"><h2>' +
                escape(line[3:]) + "</h2>"
            )

            panel = True
            continue

        if not panel:
            output.append(
                '<div class="panel">'
                '<h2>Project Credits</h2>'
            )
            panel = True

        if line.startswith("- "):
            flush_paragraph()
            items.append(line[2:])
        elif not line:
            flush_paragraph()
            flush_items()
        elif items:
            items[-1] += " " + line
        else:
            paragraph.append(line)

    flush_paragraph()
    flush_items()

    if panel:
        output.append("</div>")

    return "\n".join(output)

def make_updated(original, generated):
    section_match = re.search(
        r'<section id="view-about"[^>]*>.*?</section>',
        original,
        re.S
    )

    require(
        section_match is not None,
        "About section not found"
    )

    section = section_match.group(0)

    if BEGIN in section:
        require(
            section.count(BEGIN) == 1
            and section.count(END) == 1,
            "Invalid generated Credits markers"
        )

        updated = re.sub(
            re.escape(BEGIN) + r".*?" + re.escape(END),
            lambda _: generated,
            section,
            count=1,
            flags=re.S
        )

    else:
        vision_marker = (
            '<div class="panel"><h2>'
            'The Original Vision</h2>'
        )

        version_marker = (
            '<div class="panel"><h2>'
            'Version &amp; components</h2>'
        )

        architecture_marker = (
            '<div class="panel"><h2>'
            'Current Technical Architecture</h2>'
        )

        authors_marker = (
            '<div class="panel"><h2>'
            'Original Developers &amp; Technologies</h2>'
        )

        development_marker = (
            '<div class="panel"><h2>'
            'Monkey Incorporate — Research &amp; Development</h2>'
        )

        license_marker = (
            '<div class="panel"><h2>'
            'License &amp; Disclaimer</h2>'
        )

        footer_marker = (
            '<div class="panel">'
            '<p class="about-license">'
        )

        markers = [
            vision_marker,
            version_marker,
            architecture_marker,
            authors_marker,
            development_marker,
            license_marker,
            footer_marker
        ]

        for marker in markers:
            require(
                section.count(marker) == 1,
                f"Unexpected UI structure: {marker}"
            )

        positions = [section.index(m) for m in markers]

        require(
            positions == sorted(positions),
            "Unexpected panel ordering"
        )

        vision, version, architecture, authors, \
            development, license_start, footer = positions

        # Preserve original version and build information.
        version_panel = section[version:architecture]

        # Preserve existing upstream source URLs.
        author_panel = section[authors:development]

        urls = list(dict.fromkeys(
            re.findall(
                r'href="(https://[^"]+)"',
                author_panel
            )
        ))

        require(urls, "Original source links not found")

        source_links = [
            '<div class="panel">',
            '<h2>Original source repositories</h2>',
            '<div class="about-stack">'
        ]

        for url in urls:
            label = url.rstrip("/").split("/")[-1]

            source_links.append(
                '<div><a href="' + escape(url, quote=True) +
                '" target="_blank" rel="noopener noreferrer">' +
                escape(label) + "</a></div>"
            )

        source_links.append("</div></div>")

        # Preserve original legal information.
        license_panel = section[license_start:footer]

        updated = (
            section[:vision]
            + version_panel
            + "\n"
            + generated
            + "\n"
            + "\n".join(source_links)
            + "\n"
            + license_panel
            + "\n</section>"
        )

    require(
        "__MONKEY_VERSION__" in updated,
        "Version placeholder lost"
    )

    require(
        "__MONKEY_BUILD_ID__" in updated,
        "Build placeholder lost"
    )

    require(
        "License &amp; Disclaimer" in updated,
        "Legal information lost"
    )

    require(
        "I/O Control &amp; Monitor" in updated,
        "New diagnostic name missing"
    )

    require(
        "AI-assisted" not in updated,
        "Old Credits paragraph remains"
    )

    require(
        updated.count(BEGIN) == 1
        and updated.count(END) == 1,
        "Generated section validation failed"
    )

    return (
        original[:section_match.start()]
        + updated
        + original[section_match.end():]
    )

def main():
    source = SOURCE.read_text(encoding="utf-8")

    digest = hashlib.sha256(
        SOURCE.read_bytes()
    ).hexdigest()

    generated = (
        BEGIN + "\n"
        + "<!-- Credits SHA256: " + digest + " -->\n"
        + render_markdown(source) + "\n"
        + END
    )

    check = "--check" in sys.argv

    changes = []

    for target in TARGETS:
        original = target.read_text(encoding="utf-8")
        updated = make_updated(original, generated)

        # Verify that no other UI section was modified.
        def outside_about(text):
            return re.sub(
                r'<section id="view-about"[^>]*>.*?</section>',
                "<ABOUT_SECTION>",
                text,
                count=1,
                flags=re.S
            )

        require(
            outside_about(original) == outside_about(updated),
            f"Unrelated UI change: {target}"
        )

        changes.append((target, original, updated))

    # Validate both targets before writing either one.
    for target, original, updated in changes:
        if check:
            require(
                original == updated,
                f"Credits out of sync: {target}"
            )
        elif original != updated:
            target.write_text(updated, encoding="utf-8")

        print(
            "OK:",
            target.relative_to(ROOT)
        )

    print("Credits SHA256:", digest)
    print("Unrelated UI sections: UNCHANGED")

if __name__ == "__main__":
    main()
