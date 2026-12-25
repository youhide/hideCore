#!/usr/bin/env python3
"""Builds the website's guide from docs/guide/, and checks the whole site's links.

Every page of docs/guide/ is listed in GROUPS, in the order a reader meets them.
The Markdown works on GitHub too: its links are to the files beside it, and its
pictures are the site's.

Usage: scripts/build-docs.py SITE
SITE is a copy of site/: the guide goes to SITE/guide/. A link or an anchor that
leads nowhere, in any page of SITE, fails.
Needs what scripts/docs-requirements.txt names:
pip install --require-hashes -r scripts/docs-requirements.txt
"""

import html
import re
import sys
from html.parser import HTMLParser
from pathlib import Path
from urllib.parse import unquote, urlsplit

import markdown

ROOT = Path(__file__).resolve().parent.parent
SOURCE = ROOT / "docs" / "guide"
GITHUB = "https://github.com/youhide/hideCore"
SPONSOR = "https://github.com/sponsors/youhide"

# (page, what a search engine says of it), by group
GROUPS = [
    ("Begin", [
        ("index", "Open hideCore, send Docker commands to it, and run a container and a Compose project."),
        ("install", "Install hideCore on macOS, Debian, Ubuntu, Fedora and other Linux systems."),
        ("moving", "Copy images and volumes from another Docker engine, or run hideCore next to it."),
    ]),
    ("Use", [
        ("containers", "Run containers and Compose projects, look into them, change them and stop them."),
        ("images-volumes", "Pull, tag and push images, make, copy and move volumes, and get the space back."),
        ("builds", "Build a folder with a Dockerfile, build it again, and clear the cache."),
        ("files", "Mount folders, reload on save, and keep generated folders fast."),
        ("ports", "Publish ports, and open containers by name without one."),
        ("https", "Open the names of containers over HTTPS with a certificate of your own."),
        ("machines", "Make a Linux machine, open a shell, use ssh, and choose what it sees."),
        ("devices", "Flash a board or read a serial port from a container or a Linux machine on a Mac."),
        ("kubernetes", "Run a small Kubernetes cluster on the same Docker, and turn it off again."),
        ("processors", "Run and build images for another processor."),
        ("other-computers", "See and run the Docker of a server in the app, over SSH."),
    ]),
    ("Look after it", [
        ("settings", "Every setting of hideCore, in the app and in config.toml."),
        ("command-line", "What the hidecore command does."),
        ("updates", "How hideCore finds a new version, and how to install it."),
        ("removing", "Remove hideCore, and what stays on the computer."),
        ("troubleshooting", "What to do when hideCore, a container or a port does not work."),
    ]),
]
PAGES = [page for _, pages in GROUPS for page in pages]


def slug(text: str, separator: str = "-") -> str:
    """An anchor as GitHub makes it, so that a link works in both places."""
    return re.sub(r"[^\w\- ]", "", text.strip().lower()).replace(" ", separator)


def convert(page: str) -> tuple[str, str, list]:
    """A page's title, its HTML, and its sections."""
    text = (SOURCE / f"{page}.md").read_text(encoding="utf-8")
    text = re.sub(r"\]\(([\w-]+)\.md(#[\w-]+)?\)", r"](\1.html\2)", text)
    text = text.replace("](../../site/", "](../")
    md = markdown.Markdown(
        extensions=["tables", "fenced_code", "sane_lists", "toc"],
        extension_configs={"toc": {"slugify": slug}},
    )
    content = md.convert(text)
    [title] = md.toc_tokens
    # What is wider than a phone scrolls by itself, by keyboard too.
    content = re.sub(r"<pre>", '<pre tabindex="0">', content)
    content = content.replace("<table>", '<div class="table" tabindex="0"><table>')
    content = content.replace("</table>", "</table></div>")
    content = re.sub(r"<th></th>", "<td></td>", content)
    content = re.sub(
        r'<h([23]) id="([^"]+)">(.*?)</h\1>',
        r'<h\1 id="\2">\3<a class="anchor" href="#\2" aria-label="Link to this section">#</a></h\1>',
        content,
    )
    content = content.replace('<img alt="', '<img loading="lazy" width="2160" height="1402" alt="')
    return title["name"], content, title["children"]


def sidebar(current: str, pages: dict) -> str:
    out = []
    for group, members in GROUPS:
        out.append(f'<h2 id="group-{slug(group)}">{group}</h2><ul aria-labelledby="group-{slug(group)}">')
        for page, _ in members:
            title, _, sections = pages[page]
            here = page == current
            out.append(f'<li><a href="{page}.html"{" aria-current=page" if here else ""}>{title}</a>')
            if here and sections:
                links = (f'<li><a href="#{one["id"]}">{one["name"]}</a></li>' for one in sections)
                out.append(f'<ul class="sections">{"".join(links)}</ul>')
            out.append("</li>")
        out.append("</ul>")
    return "".join(out)


def pager(index: int, pages: dict) -> str:
    links = []
    for at, name, words in ((index - 1, "prev", "Previous"), (index + 1, "next", "Next")):
        if 0 <= at < len(PAGES):
            page = PAGES[at][0]
            links.append(
                f'<a class="{name}" rel="{name}" href="{page}.html"><span>{words}</span>{pages[page][0]}</a>'
            )
    return "".join(links)


class Page(HTMLParser):
    """The places in a page, and where it leads."""

    def __init__(self, file: Path):
        super().__init__()
        self.ids, self.links = set(), []
        self.feed(file.read_text(encoding="utf-8"))

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if "id" in attrs:
            self.ids.add(attrs["id"])
        self.links += [attrs[name] for name in ("href", "src") if attrs.get(name)]


def broken(site: Path) -> list[str]:
    """Links of the site's pages to a file or an anchor that is not there."""
    pages = {file.resolve(): Page(file) for file in site.rglob("*.html")}
    wrong = []
    for file, page in pages.items():
        for link in page.links:
            parts = urlsplit(link)
            if parts.scheme or parts.netloc:
                # The guide is about using hideCore. How it is made is on GitHub.
                if link.startswith(f"{GITHUB}/") and re.search(r"/docs(/(?!guide/)|$)", link):
                    wrong.append(f"{file.relative_to(site.resolve())}: {link} is not for the site")
                continue
            target = (file.parent / unquote(parts.path)).resolve() if parts.path else file
            if target.is_dir():
                target /= "index.html"
            anchor = unquote(parts.fragment)
            if not target.is_file() or anchor and anchor not in pages.get(target, page).ids:
                wrong.append(f"{file.relative_to(site.resolve())}: {link} leads nowhere")
    return wrong


def build(site: Path) -> None:
    listed, there = {page for page, _ in PAGES}, {file.stem for file in SOURCE.glob("*.md")}
    if listed != there:
        sys.exit(f"docs/guide/ and GROUPS differ: {', '.join(sorted(listed ^ there))}")
    out = site / "guide"
    out.mkdir(exist_ok=True)
    template = (ROOT / "scripts" / "docs-page.html").read_text(encoding="utf-8")
    pages = {page: convert(page) for page, _ in PAGES}
    for index, (page, about) in enumerate(PAGES):
        title, content, _ = pages[page]
        values = {
            "title": title,
            "about": html.escape(about),
            "page": page,
            "sidebar": sidebar(page, pages),
            "content": content,
            "pager": pager(index, pages),
            "github": GITHUB,
            "sponsor": SPONSOR,
        }
        text = re.sub(r"\{\{(\w+)\}\}", lambda found: values[found[1]], template)
        (out / f"{page}.html").write_text(text, encoding="utf-8")
    if wrong := broken(site):
        sys.exit("\n".join(wrong))
    print(f"{len(PAGES)} pages in {out}")


if __name__ == "__main__":
    if len(sys.argv) != 2 or not Path(sys.argv[1], "index.html").is_file():
        sys.exit(__doc__)
    build(Path(sys.argv[1]))
