"""Spot check of the `mdn` pack against the upstream page text (plan node 69/L3).

Usage: python -I spot_check_mdn.py <unpacked mdn/content archive dir> <pack.db> [count]

Draws `count` (default 100) entries with a fixed seed, finds each page's `index.md` in the
archive and checks that the words of the pack text appear in the upstream page, in the same
order (words of dropped sections and macro arguments are skipped upstream, so the check is
one-way). An entry passes when its body has at least one word that is not a stopword, its
headword equals the page's front-matter title (a method's trailing "()" ignored), at most 2% of
its words are absent from the page and at most 10% are out of order. Exit status is 1 when any entry fails.
"""
import os
import random
import re
import sqlite3
import sys
import urllib.parse

STOPWORDS = frozenset(
    "a an and are as at be by for from has have in is it its of on or that the this to was with".split()
)
PREFIX = "https://developer.mozilla.org/en-US/docs/"


def words(text):
    return re.findall(r"[a-z0-9]+", text.lower())


def page_path(root, url):
    slug = urllib.parse.unquote(url[len(PREFIX):]).lower()
    slug = slug.replace(":", "_colon_").replace("*", "_star_")
    return os.path.join(root, "files", "en-us", slug, "index.md")


def main(argv):
    archive, db = argv[1], argv[2]
    count = int(argv[3]) if len(argv) > 3 else 100
    top = os.path.join(archive, sorted(os.listdir(archive))[0])
    con = sqlite3.connect("file:%s?mode=ro" % db, uri=True)
    rows = con.execute("select headword, url, body from entry order by id").fetchall()
    random.seed(69003)
    failed = 0
    for headword, url, body in random.sample(rows, count):
        path = page_path(top, url)
        if not os.path.exists(path):
            print("MISSING", headword, url)
            failed += 1
            continue
        with open(path, encoding="utf-8") as handle:
            upstream = words(handle.read())
        known = set(upstream)
        pos = misordered = absent = 0
        body_words = words(body)
        for word in body_words:
            if word not in known:
                absent += 1
            try:
                pos = upstream.index(word, pos) + 1
            except ValueError:
                misordered += 1
        total = max(1, len(body_words))
        match = re.search(r'^title:\s*(.+?)\s*$', open(path, encoding="utf-8").read(), re.M)
        title = match.group(1) if match else None
        if title and len(title) > 1 and title[0] == title[-1] and title[0] in "\"'":
            title = title[1:-1]
        if title and title.endswith("()"):
            title = title[:-2]
        if not any(w not in STOPWORDS for w in body_words):
            print("EMPTY", headword, url)
            failed += 1
        elif title != headword:
            print("TITLE", headword, url, title)
            failed += 1
        elif absent / total > 0.02 or misordered / total > 0.10:
            print("FAIL", headword, url, len(body_words), absent, misordered)
            failed += 1
    print("checked %d, passed %d, failed %d" % (count, count - failed, failed))
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
