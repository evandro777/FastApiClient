"""Design operation page checks on private Xvfb with a temporary OpenAPI project; requires a debug build,
Pillow, xdotool, xwd, ffmpeg and tesseract. Pointer targets come from window OCR, never fixed coordinates.
Checks: the page opens without tabs, typing in a row keeps its focus while the draft updates, the outline scrolls the
page, Add response picks the next status, and a schema opens in place.
"""
import csv
import io
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time

from PIL import Image

ROOT = Path(__file__).resolve().parents[1]
OUT = ROOT / "target/ui-snapshots"
OUT.mkdir(parents=True, exist_ok=True)
data = tempfile.TemporaryDirectory(prefix="fastapiclient-design-")
env = dict(os.environ, DISPLAY=":111", XDG_DATA_HOME=data.name, XDG_RUNTIME_DIR=data.name,
           XDG_CACHE_HOME=data.name, LANG="C", FASTAPICLIENT_THEME="light")
env.pop("FASTAPICLIENT_FIXTURES", None)
env.pop("FASTAPICLIENT_PAGE", None)
home = Path(data.name) / "FastApiClient"
(home / "projects").mkdir(parents=True)
project = home / "projects/design.json"
# Twelve parameters make the page taller than the window, so the outline has something to scroll.
document = {
    "openapi": "3.1.0",
    "info": {"title": "Items", "version": "1"},
    "paths": {"/items": {"get": {
        "summary": "List items",
        "parameters": [{"name": f"p{i}", "in": "query", "schema": {"type": "string"}} for i in range(1, 13)],
        "responses": {"200": {"description": "OK"}},
    }}},
}
project.write_text(json.dumps({"id": "design", "name": "Design checks", "requests": [], "folders": [],
                               "openapi": document, "openapi_source": json.dumps(document),
                               "openapi_format": "json"}))
(home / "settings.toml").write_text('last_project = "design"\ntheme = "light"\n')
window = None


def run(*args, check=True):
    return subprocess.run(args, env=env, text=True, capture_output=True, check=check, timeout=10)


def keys(*args):
    run("xdotool", "key", "--clearmodifiers", *args)
    time.sleep(0.15)


def type_text(text):
    run("xdotool", "type", "--clearmodifiers", "--delay", "40", text)
    time.sleep(0.3)


def lines(name="design-current"):
    """OCR lines as (text, left, top, width, height), words joined per line."""
    time.sleep(0.2)
    path = OUT / f"{name}.png"
    pixels = subprocess.run(["xwd", "-id", window, "-silent"], env=env, capture_output=True, check=True, timeout=10).stdout
    subprocess.run(["ffmpeg", "-y", "-loglevel", "error", "-f", "xwd_pipe", "-i", "-", str(path)],
                   input=pixels, capture_output=True, check=True, timeout=10)
    tsv = run("tesseract", str(path), "stdout", "--psm", "11", "tsv").stdout
    words = [r for r in csv.DictReader(io.StringIO(tsv), delimiter="\t", quoting=csv.QUOTE_NONE) if r["text"].strip()]
    return words, Image.open(path).convert("RGB")


def find(phrase, words):
    """Every occurrence of the consecutive words of `phrase`, as (left, top, width, height)."""
    parts = phrase.split()
    found = []
    for i in range(len(words) - len(parts) + 1):
        chunk = words[i:i + len(parts)]
        # Sparse OCR puts each word in its own block, so "same line" is the same vertical position.
        if [w["text"].strip("‘’'`|\"") for w in chunk] == parts and all(abs(int(w["top"]) - int(chunk[0]["top"])) < 8 for w in chunk):
            left = int(chunk[0]["left"])
            right = int(chunk[-1]["left"]) + int(chunk[-1]["width"])
            found.append((left, int(chunk[0]["top"]), right - left, int(chunk[0]["height"])))
    return found


def click(phrase, which="first", start=False):
    words, _ = lines()
    hits = find(phrase, words)
    assert hits, f"Missing {phrase!r}: {[w['text'] for w in words]}"
    # "first": leftmost (the form, not the outline); "right": rightmost (the outline column).
    left, top, width, height = max(hits, key=lambda t: t[0]) if which == "right" else min(hits, key=lambda t: t[0])
    x = left + (8 if start else width // 2)
    run("xdotool", "mousemove", "--window", window, str(x), str(top + height // 2), "click", "1")
    time.sleep(0.4)


def saved():
    time.sleep(1.2)  # the normal autosave
    return json.loads(json.loads(project.read_text())["openapi_draft"])


def operation():
    return saved()["paths"]["/items"]["get"]


server = subprocess.Popen(["Xvfb", env["DISPLAY"], "-screen", "0", "1600x1000x24", "-nolisten", "tcp"], stderr=subprocess.PIPE)
app = None
try:
    time.sleep(0.5)
    assert server.poll() is None, server.stderr.read().decode()
    app = subprocess.Popen([ROOT / "target/debug/fastapiclient"], env=env, stderr=subprocess.PIPE)
    for _ in range(60):
        found = run("xdotool", "search", "--onlyvisible", "--name", "FastApiClient", check=False).stdout.splitlines()
        if found:
            window = found[0]
            break
        time.sleep(0.1)
    assert window, "No app window"
    run("xdotool", "windowsize", "--sync", window, "1400", "980")
    run("xdotool", "windowfocus", "--sync", window)

    click("GET")  # the operation's row in the sidebar; OCR reads the route itself unreliably
    click("Design Source", start=True)  # "Design" alone also matches the project name
    words, _ = lines("design-page")
    assert find("Method and route", words) and find("Parameters", words), "The operation page did not open"
    assert not find("API info", words), "The document tabs are still shown beside an operation"

    # Typing keeps its focus: every key refreshes the page from the draft.
    # OCR cannot read short names, so the first name field is found by layout: the row of the topmost Remove button,
    # at the left edge the Summary label marks.
    words, _ = lines()
    form_left = min(left for left, *_ in find("Summary", words))
    _, top, _, height = min(find("Remove", words), key=lambda hit: hit[1])
    run("xdotool", "mousemove", "--window", window, str(form_left + 60), str(top + height // 2), "click", "1")
    time.sleep(0.3)
    keys("ctrl+a")
    type_text("renamed")
    assert operation()["parameters"][0]["name"] == "renamed", operation()["parameters"][0]
    print("PASS: typing in a parameter row keeps its focus while the draft updates", flush=True)

    _, before = lines("design-before-jump")
    summary_before = find("Summary", lines()[0])
    assert summary_before, "Summary is not on screen before the jump"
    click("Responses", "right")
    words, _ = lines("design-after-jump")
    assert not find("Summary", words), "The outline did not scroll the page"
    assert find("Remove from draft", words), "The end of the page is not in view after the jump"
    print("PASS: the outline scrolls the page to the section", flush=True)

    # At the end of the page the last section is the highlighted one, not the one that merely reached the top. The
    # pointer leaves the outline first, or hover would light the entry it clicked.
    words, _ = lines()
    title = next(w for w in words if w["text"].startswith("Items"))
    run("xdotool", "mousemove", "--window", window, str(int(title["left"]) + 5), str(int(title["top"]) + 5))
    time.sleep(0.4)
    words, image = lines("design-outline-end")

    def shade(phrase):
        left, top, _, height = max(find(phrase, words), key=lambda hit: hit[0])  # rightmost: the outline's entry
        return sum(image.getpixel((left - 6, top + height // 2)))

    assert abs(shade("Responses") - shade("Request body")) > 20, "The last section is not highlighted at the end"
    assert abs(shade("Parameters") - shade("Request body")) <= 6, "An earlier section is still highlighted at the end"
    print("PASS: the outline highlights the last section at the end of the page", flush=True)

    click("Add response")
    assert sorted(operation()["responses"]) == ["200", "201"], operation()["responses"]
    print("PASS: Add response takes the next free status", flush=True)

    click("Method and route", "right")
    click("Schema", "first")
    words, _ = lines("design-schema-open")
    assert find("Save field", words), "The schema did not open under its row"
    assert find("Method and route", words) and not find("API info", words), "Opening a schema navigated away"
    click("Example")  # the switch inside the editor; the row itself has no room for a second button
    assert "example" in operation()["parameters"][0], operation()["parameters"][0]
    assert find("Save field", lines()[0]), "Switching to Example closed the editor"
    click("Close")
    words, _ = lines()
    assert not find("Save field", words), "Close left the editor open"
    print("PASS: a schema and an example open, switch and close in place", flush=True)

    # Removing the operation asks first: Escape keeps it, Return removes it.
    click("Responses", "right")
    click("Remove from draft")
    assert find("Remove operation", lines("design-remove-prompt")[0]), "No confirmation before removing"
    keys("Escape")
    assert not find("Remove operation", lines()[0]), "Escape left the prompt open"
    assert "get" in saved()["paths"]["/items"], "Cancelling removed the operation"
    click("Remove from draft")
    assert find("Remove operation", lines("design-remove-again")[0]), "The prompt did not open a second time"
    keys("Return")
    lines("design-remove-confirmed")
    assert "get" not in saved()["paths"]["/items"], "Confirming did not remove the operation"
    print("PASS: removing the operation asks first; Escape keeps it, Return removes it", flush=True)
finally:
    if app:
        app.terminate()
        app.wait(timeout=5)
    server.terminate()
    server.wait(timeout=5)
