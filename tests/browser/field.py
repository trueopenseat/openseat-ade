#!/usr/bin/env python3
"""A stand-in for an agent that draws a message field with a frame.

`full` takes the whole screen, shows the last three rows of the field and has
the cursor behind the text. `bare` is the same without a sign before the field,
and what was said last stands right above it. `below` draws under what it has said, lets the
field grow, and keeps the cursor hidden under it. Both write more lines at the
moment a message arrives, as an agent at work does. After the message `ask`, a
question is open that ignores letters and takes Enter as a yes. The full screen
is then drawn slowly, with a rest behind an old message.
"""
import os, signal, sys, textwrap, time, tty

bare = sys.argv[1] == "bare"
full = bare or sys.argv[1] == "full"
past, line, asks, count, drawn = [], "", False, 0, 0
tty.setraw(0)


def draw(*new):
    global drawn
    # A new size waits until the picture is whole.
    signal.pthread_sigmask(signal.SIG_BLOCK, {signal.SIGWINCH})
    past.extend(new)
    columns, height = os.get_terminal_size(0)
    rows = [r for l in line.split("\n") for r in textwrap.wrap(l, columns - 6) or [""]]
    if asks:
        field = ["Do you trust this folder?", " 1. No, exit"]
        rows = []
    else:
        rows = rows[-3:] if full else rows
        field = ["╭" + "─" * (columns - 3) + "╮"]
        field += [f"│ {'  ' if i or bare else '❯ '}{r:{columns - 7}}│" for i, r in enumerate(rows)]
        field += ["╰" + "─" * (columns - 3) + "╯"]
        if full:
            field += ["" if line else "  ? for help"]
    if full:
        room = height - len(field)
        shown = [""] * (room - len(past)) + past[-room:] + field
        # Row by row, so that nothing scrolls while the size changes.
        drawing = [f"\x1b[{y};1H{r[:columns]}" for y, r in enumerate(shown, 1)]
        drawing[0] = "\x1b[2J" + drawing[0]
        if asks and "> ask me" in shown:
            rest = len(shown) - shown[::-1].index("> ask me")
            os.write(1, "".join(drawing[:rest]).encode())
            time.sleep(0.3)
            drawing = drawing[rest:]
        text = "".join(drawing)
        if rows:
            text += f"\x1b[{height - 2};{len(rows[-1]) + 5}H"
    else:
        field += ["", "  ? for help"]
        text = f"\r\x1b[{drawn}A\x1b[J" if drawn else "\r"
        if asks:
            # Some agents write all that was said once more.
            text, new = "\x1b[3J\x1b[H\x1b[J", past
        text += "".join(l + "\r\n" for l in new) + "\r\n".join(field)
        drawn = len(field) - 1
    os.write(1, text.encode())
    signal.pthread_sigmask(signal.SIG_UNBLOCK, {signal.SIGWINCH})


os.write(1, ("\x1b[?2004h" + ("\x1b[?1049h" if full else "\x1b[?25l")).encode())
signal.signal(signal.SIGWINCH, lambda *_: draw())
draw("READY")
while True:
    data = os.read(0, 65536).decode()
    if asks:
        # Old messages move and are drawn anew, but nothing is taken.
        draw("CONFIRMED" if data == "\r" else "still at work")
    elif data == "\r":
        said, line, count = line, "", count + 1
        asks = said == "ask"
        words = ["> " + l if not i else "  " + l for i, l in enumerate(said.split("\n"))]
        draw(*[f"TAKEN {count}", *words] if bare else [*words, f"TAKEN {count}"])
    else:
        line += data.replace("\x1b[200~", "").replace("\x1b[201~", "")
        draw(*["at work"] * (count % 4))
