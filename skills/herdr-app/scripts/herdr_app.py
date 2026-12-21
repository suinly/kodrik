"""Narrow local Herdr App bridge, invoked via Kodrik's existing shell tool."""

import argparse
import json
import os
import re
import subprocess
import unicodedata


class HerdrError(Exception):
    pass


def command(*args, timeout=10):
    name = " ".join(args[:2])
    try:
        result = subprocess.run(args, stdin=subprocess.DEVNULL, capture_output=True,
                                timeout=timeout, check=True)
        data = json.loads(result.stdout)
    except (OSError, ValueError, subprocess.SubprocessError):
        # CLI failures and tracebacks can include terminal names, paths or prompts.
        raise HerdrError(f"{name} failed or returned invalid JSON.") from None
    if not isinstance(data, dict) or "error" in data:
        raise HerdrError(f"{name} did not return a result.")
    return data


def local_panes():
    app = command("herdr-app", "ls")
    try:
        for space in app["spaces"]:
            if space["machine"] is not None:
                continue
            for tab in space["tabs"]:
                for pane in tab["terminals"]:
                    # Admit canonical local addresses only, never names or machine/address.
                    if re.fullmatch(r"t[1-9][0-9bcdfghjkmnpqrstvwxyz]{0,6}", pane["terminal"]):
                        yield space, tab, pane
    except (KeyError, TypeError):
        raise HerdrError("Unsupported Herdr App layout response.") from None


def target(pane_id, terminal):
    matches = [(s, t, p) for s, t, p in local_panes()
               if p["pane"] == pane_id or p["terminal"] == terminal]
    if len(matches) != 1 or (matches[0][2]["pane"], matches[0][2]["terminal"]) != (pane_id, terminal):
        raise HerdrError("No unique local App pane with that pane ID and terminal address. List again.")
    space, tab, pane = matches[0]
    record = command("hc", "get", "--json", terminal)
    labels = record.get("labels")
    if (record.get("address") != terminal or record.get("state") != "live"
            or not isinstance(labels, dict) or labels.get("herdr.space") != space["id"]
            or (labels.get("herdr.tab") or f"adopt:tb:{terminal}") != tab["id"]):
        raise HerdrError("The local core does not agree with the App's live pane; check the session and list again.")
    return pane, record


def prompt_text(text):
    if (not text.strip() or text.lstrip().startswith(("/", "!")) or len(text) > 4000
            or any(unicodedata.category(char) in ("Zl", "Zp") or unicodedata.category(char).startswith("C")
                   for char in text)):
        raise HerdrError("Supply a single-line plain task prompt (no control characters or slash/shell commands).")
    return text


def submit(terminal, text, pane, record):
    status = record.get("status")
    app = pane.get("app")
    if (not app or pane.get("status") not in ("idle", "done") or not isinstance(status, dict)
            or status.get("app") != app or status.get("state") != "idle" or not record.get("pid")):
        raise HerdrError("The selected pane must be a live, idle agent in both App and Core. Nothing was sent.")
    if record.get("submit") not in (None, "enter") or terminal == os.environ.get("HC_TERMINAL_ID"):
        raise HerdrError("Refusing a custom submission key or the calling terminal. Nothing was sent.")
    try:
        # Core rechecks idle immediately before typing; do not force or fall back to keys.
        reply = command("hc", "send", "--json", "--if", "idle", "--", terminal, text, timeout=75)
        if not isinstance(reply.get("started"), bool):
            raise HerdrError("Core did not report whether the agent started.")
    except HerdrError as error:
        raise HerdrError(f"{error} Delivery unconfirmed; do not retry automatically. Read the selected pane first.") from None
    print(json.dumps({"pane": pane["pane"], "terminal": terminal, "started": reply["started"]}))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    verbs = parser.add_subparsers(dest="verb", required=True)
    verbs.add_parser("list")
    for verb in ("read", "prompt"):
        sub = verbs.add_parser(verb)
        sub.add_argument("pane")
        sub.add_argument("terminal")
        if verb == "prompt":
            sub.add_argument("text")
    args = parser.parse_args()
    try:
        if args.verb == "list":
            print(json.dumps([{"space": s.get("name"), "tab": t.get("name"),
                               **{k: p.get(k) for k in ("pane", "terminal", "name", "app", "status")}}
                              for s, t, p in local_panes()]))
            return
        text = prompt_text(args.text) if args.verb == "prompt" else None
        pane, record = target(args.pane, args.terminal)
        if text is not None:
            submit(args.terminal, text, pane, record)
        else:
            # Positive history counts can scroll a full-screen application.
            screen = command("hc", "read", "--json", "--lines", "0", args.terminal)
            if not isinstance(screen.get("text"), str):
                raise HerdrError("Core returned no screen text.")
            print("".join(c for c in screen["text"][-16000:]
                          if c in "\n\t" or not unicodedata.category(c).startswith("C")))
    except (HerdrError, KeyError) as error:
        parser.exit(1, f"Herdr App: {error if isinstance(error, HerdrError) else 'Unsupported layout response.'}\n")


if __name__ == "__main__":
    main()
