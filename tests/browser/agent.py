#!/usr/bin/env python3
"""A stand-in for an agent: a prompt in the terminal that runs what it is told.

Modes, as the first argument: `paste` turns on bracketed paste, `plain` does
not, `ask` has a question open that ignores letters and takes Enter as a yes.
"""
import os, subprocess, sys, termios, tty

mode = sys.argv[1]
if "--resumed" in sys.argv:
    print("RESUMED", end="\r\n")
if "--intro" in sys.argv:
    print("INTRO", "ade help" in sys.argv[sys.argv.index("--intro") + 1], end="\r\n")
old = termios.tcgetattr(0)
tty.setraw(0)


def out(text):
    os.write(1, text.replace("\n", "\r\n").encode())


try:
    if mode == "ask":
        out("Do you trust this folder?\n 1. No, exit\n")
        while (c := os.read(0, 1000)) not in (b"\r",):
            pass
        out("CONFIRMED\n")
        mode = "paste"
    if mode == "paste":
        out("\x1b[?2004h")
    # Ask the terminal something, as real agents do. The answer must not
    # come again when the output is replayed.
    out("\x1b[c")
    out("> ")
    line, count = "", 0
    while True:
        data = os.read(0, 65536).decode()
        if data.startswith("\x1b["):
            if data.startswith("\x1b[?"):
                count += 1
                line = ""
                out(f"\r\nANSWERS {count}\r\n> ")
                continue
        if data == "\x03":
            break
        data = data.replace("\x1b[200~", "").replace("\x1b[201~", "")
        enter = data.endswith("\r")
        line += data.rstrip("\r")
        out(data.rstrip("\r"))
        if not enter:
            continue
        out("\n")
        if line == "exit":
            sys.exit(5)
        if line.startswith("!"):
            r = subprocess.run(line[1:], shell=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, stdin=subprocess.DEVNULL)
            out(r.stdout + f"code {r.returncode}\n")
        else:
            out(f"GOT {line!r}\n")
        line = ""
        out("> ")
finally:
    termios.tcsetattr(0, termios.TCSADRAIN, old)
