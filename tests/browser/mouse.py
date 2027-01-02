#!/usr/bin/env python3
"""A stand-in for an agent that takes the whole screen and the mouse, as Claude
Code does: it scrolls by itself, and hands what was selected to the terminal to
be copied. A `c` copies, too, and an `l` does so a moment after nobody asked.
"""
import base64, os, re, sys, time, tty

tty.setraw(0)
top, seen = 50, 0


def out(text):
    os.write(1, text.encode())


def copy(text):
    out(f"\x1b]52;c;{base64.b64encode(text.encode()).decode()}\x07")


def draw(what=""):
    out("\x1b[H" + "".join(f"line {top + i}\x1b[K\r\n" for i in range(8)) + f"{what}\x1b[K")


out("\x1b[?1049h\x1b[2J\x1b[?1000h\x1b[?1002h\x1b[?1003h\x1b[?1006h")
draw("READY")
while data := os.read(0, 65536).decode():
    if "\x03" in data:
        break
    for button, x, y, end in re.findall(r"\x1b\[<(\d+);(\d+);(\d+)([Mm])", data):
        if button in ("64", "65"):
            top += -1 if button == "64" else 1
            draw("SCROLLED")
        elif button == "0" and end == "m":
            copy("chosen — in the agent")
            draw("RELEASED")
    if data == "c":
        copy("asked with a key")
        draw("KEY")
    if data == "l":
        time.sleep(7)
        copy("nobody asked")
        draw("LATE")
