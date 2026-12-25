#!/usr/bin/env python3
"""Builds the website's guide from docs/guide/, and checks the whole site's links.

Every page of docs/guide/ is listed in GROUPS, in the order a reader meets them.
The Markdown works on GitHub too: its links are to the files beside it, and its
pictures are the site's.

Usage: scripts/build-docs.py SITE
SITE is a copy of site/: the guide goes to SITE/guide/. A link or an anchor that
leads nowhere, in any page of SITE, fails. SITE/sitemap.xml and SITE/llms.txt list
the pages, for search engines and for the tools that read a site for a language model.
Needs what scripts/docs-requirements.txt names:
pip install --require-hashes -r scripts/docs-requirements.txt
"""

import html
import json
import re
import sys
from html.parser import HTMLParser
from pathlib import Path
from urllib.parse import unquote, urlsplit

import markdown

ROOT = Path(__file__).resolve().parent.parent
SOURCE = ROOT / "docs" / "guide"
ADDRESS = "https://hidecore.app/"
GITHUB = "https://github.com/youhide/hideCore"
SPONSOR = "https://github.com/sponsors/youhide"

# (page, its title in a search, what a search says of it), by group. The page's own
# heading is short, as the reader already is in the guide: a search has no such context.
GROUPS = [
    ("Begin", [
        ("index", "First steps with Docker in hideCore", "Open hideCore, send Docker commands to it, and run a container and a Compose project on macOS, Windows or Linux."),
        ("install", "Install hideCore on macOS, Windows and Linux", "Install hideCore with Homebrew, a .dmg, the Windows installer, a .deb, an .rpm or an AppImage, and what each system needs."),
        ("moving", "Move Docker images and volumes from another engine", "Copy images and volumes from another Docker engine into hideCore, or run both side by side with Docker contexts."),
    ]),
    ("Use", [
        ("containers", "Run Docker containers and Compose projects in an app", "Run containers and Compose projects, read their logs, open a shell, change them and stop them, without a terminal."),
        ("images-volumes", "Manage Docker images, volumes and networks", "Pull, tag and push Docker images, make, copy and move volumes, and get the disk space back."),
        ("builds", "Build Docker images and clear the build cache", "Build a folder with a Dockerfile, see each step, build it again, and clear the build cache."),
        ("files", "Docker bind mounts, hot reload and fast node_modules", "Mount folders in containers, reload on save without polling, and keep node_modules and other generated folders fast."),
        ("ports", "Docker ports, and containers by name on localhost", "Publish container ports, and open containers by name under localhost without publishing one."),
        ("https", "Local HTTPS for Docker containers", "Open containers over HTTPS on localhost with a certificate authority of your own."),
        ("machines", "Linux machines on macOS, Windows and Linux", "Make an Ubuntu, Debian, Fedora, Arch or Alpine machine, open a shell, use ssh, and choose what it sees."),
        ("devices", "Use a serial port or USB board in Docker on a Mac", "Flash a board or read a USB serial adapter from a container or a Linux machine on a Mac."),
        ("kubernetes", "Run a local Kubernetes cluster", "Run a small Kubernetes cluster on the same Docker as your containers, use images without a registry, and turn it off again."),
        ("processors", "Run and build arm64 and amd64 Docker images", "Run and build Docker images for another processor: arm64 on Intel and AMD, amd64 on ARM."),
        ("other-computers", "Manage Docker on a remote server over SSH", "See and run the containers, images, volumes and logs of a server in the app, over SSH, with no port to open."),
    ]),
    ("Look after it", [
        ("settings", "Settings: memory, processors, disk and sleep", "Every setting of hideCore, in the app and in config.toml: processors, memory, disk, sleep and shared folders."),
        ("command-line", "The hidecore command line", "What the hidecore command does: status, machines, shells, Kubernetes, moving from another engine, and more."),
        ("updates", "Update hideCore", "How hideCore finds a new version, and how to install it on macOS, Windows and Linux."),
        ("removing", "Uninstall hideCore and delete its data", "Remove hideCore from macOS, Windows or Linux, and what stays on the computer until you delete it."),
        ("troubleshooting", "Fix Docker, container and port problems", "What to do when hideCore does not start, docker does not find the engine, or a container, a port or a folder does not work."),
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
        for page, *_ in members:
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


def address(page: str) -> str:
    """Where a page of the guide is, by the one address that search engines keep."""
    return f"{ADDRESS}guide/" + ("" if page == "index" else f"{page}.html")


def facts(page: str, name: str, about: str) -> str:
    """What the page is, for search engines: https://schema.org in JSON."""
    trail = [("hideCore", ADDRESS), ("Guide", address("index"))]
    if page != "index":
        trail.append((name, address(page)))
    graph = [
        {
            "@type": "TechArticle",
            "headline": name,
            "description": about,
            "url": address(page),
            "inLanguage": "en",
            "about": {"@id": f"{ADDRESS}#app"},
            "image": f"{ADDRESS}assets/projects.png",
            "author": {"@type": "Person", "name": "youHide", "url": "https://github.com/youhide"},
        },
        {
            "@type": "BreadcrumbList",
            "itemListElement": [
                {"@type": "ListItem", "position": at, "name": words, "item": item}
                for at, (words, item) in enumerate(trail, 1)
            ],
        },
    ]
    text = json.dumps({"@context": "https://schema.org", "@graph": graph}, ensure_ascii=False)
    return text.replace("<", "\\u003c")


def lists(site: Path) -> None:
    """The site's pages, for search engines and for language models."""
    urls = [ADDRESS] + [address(page) for page, *_ in PAGES]
    rows = "".join(f"  <url><loc>{html.escape(url)}</loc></url>\n" for url in urls)
    (site / "sitemap.xml").write_text(
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        f'<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n{rows}</urlset>\n',
        encoding="utf-8",
    )
    out = [(ROOT / "scripts" / "docs-llms.txt").read_text(encoding="utf-8").rstrip()]
    for group, members in GROUPS:
        out.append(f"\n## Guide: {group.lower()}\n")
        out += [f"- [{name}]({address(page)}): {about}" for page, name, about in members]
    (site / "llms.txt").write_text("\n".join(out) + "\n", encoding="utf-8")


def build(site: Path) -> None:
    listed, there = {page for page, *_ in PAGES}, {file.stem for file in SOURCE.glob("*.md")}
    if listed != there:
        sys.exit(f"docs/guide/ and GROUPS differ: {', '.join(sorted(listed ^ there))}")
    out = site / "guide"
    out.mkdir(exist_ok=True)
    template = (ROOT / "scripts" / "docs-page.html").read_text(encoding="utf-8")
    pages = {page: convert(page) for page, *_ in PAGES}
    for index, (page, name, about) in enumerate(PAGES):
        content = pages[page][1]
        values = {
            "title": html.escape(name),
            "address": address(page),
            "facts": facts(page, name, about),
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
    lists(site)
    if wrong := broken(site):
        sys.exit("\n".join(wrong))
    print(f"{len(PAGES)} pages in {out}")


if __name__ == "__main__":
    if len(sys.argv) != 2 or not Path(sys.argv[1], "index.html").is_file():
        sys.exit(__doc__)
    build(Path(sys.argv[1]))
