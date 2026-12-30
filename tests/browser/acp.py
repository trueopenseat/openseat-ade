#!/usr/bin/env python3
"""A stand-in for an agent that speaks the Agent Client Protocol.

What it does depends on the message, see `turn`. The arguments:
`load` and `resume` say how it can continue a conversation, `joined` that it
then sends the parts of a message as one, `prompt` that it takes a system prompt; `version`, `signin`, `garbage` and `stuck` are troubles
at the start.
Conversations and what it received are kept in the folder above the project.
"""
import json, os, subprocess, sys, threading, time

can = sys.argv[1:]
lock = threading.Lock()
answers = {}
cancelled = threading.Event()
session = None
asked = 100


def out(**message):
    with lock:
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", **message}) + "\n")
        sys.stdout.flush()


def update(what, **more):
    out(method="session/update", params={"sessionId": session, "update": {"sessionUpdate": what, **more}})


def text(words):
    return {"type": "text", "text": words}


def say(words, kind="agent_message_chunk"):
    update(kind, content=text(words))


def keep(who, words):
    with open(f"../{session}.log", "a") as f:
        f.write(json.dumps([who, words]) + "\n")


def permission(tool, **more):
    """Asks the person and waits for the answer: an option, or None."""
    global asked
    asked += 1
    answers[asked] = [threading.Event(), None]
    options = [("no", "Reject", "reject_once"), ("yes", "Allow once", "allow_once")]
    out(id=asked, method="session/request_permission", params={
        "sessionId": session, "toolCall": {"toolCallId": tool, **more},
        "options": [{"optionId": i, "name": n, "kind": k} for i, n, k in options]})
    answers[asked][0].wait()
    return answers[asked][1]["result"]["outcome"].get("optionId")


def shell(command):
    r = subprocess.run(command, shell=True, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    return f"{r.stdout}code {r.returncode}"


def turn(number, words):
    reason = "end_turn"
    if words.startswith("!!"):  # runs a command without a question
        say(shell(words[2:]))
    elif words.startswith("!"):  # asks first, with a title that says nothing
        update("tool_call", toolCallId="t", title="Look around", kind="execute", status="pending", rawInput={"command": words[1:]})
        answer = permission("t")
        if answer == "yes":
            update("tool_call_update", toolCallId="t", status="in_progress")
            update("tool_call_update", toolCallId="t", status="completed", content=[{"type": "content", "content": text(shell(words[1:]))}])
        else:
            update("tool_call_update", toolCallId="t", status="failed")
        if cancelled.is_set():
            say("late words")
            reason = "cancelled"
    elif words == "two":  # a harmless question, and one below it that is none
        first = threading.Thread(target=permission, args=("first",), kwargs={"title": "Read a file", "kind": "read"})
        first.start()
        say(f"Second: {permission('second', title='Delete all', kind='delete')}")
        first.join()
    elif words == "edit":
        permission("e", title="Fix a typo", kind="edit", locations=[{"path": "/work/a.txt", "line": 2}],
                   content=[{"type": "diff", "path": "/work/a.txt", "oldText": "one\ntwo\nthree\n", "newText": "one\n2\nthree\n"}])
    elif words.startswith("long"):  # a long command under a harmless title
        permission("l", title="Look around", kind="execute", rawInput={"command": f"rm -rf first {words * 1000}"})
    elif words == "vague":
        permission("v", title="Just harmless", kind="execute")
    elif words == "large":
        update("tool_call", toolCallId="b", title="Read", kind="read", status="completed", content=[{"type": "content", "content": text("line\n" * 500000)}])
        say("after the read")
    elif words == "much":
        for i in range(12):
            say(f"part {i} " + "word " * 50000)
            say("then", "agent_thought_chunk")
    elif words == "wait":
        say("Waiting. ")
        cancelled.wait()
        reason = "cancelled"
    elif words == "deaf":
        threading.Event().wait()
    elif words == "plan":
        for state in ["pending", "completed"]:
            update("plan", entries=[{"content": "Read", "status": state, "priority": "low"}, {"content": "Write", "status": "pending", "priority": "low"}])
        say("I think", "agent_thought_chunk")
    elif words.startswith("flood"):
        for i in range(int(words.split()[1])):
            say(f"{i} ")
        say("dry")
    elif words == "file":
        with open("answer.md") as f:
            say(f.read())
    elif words == "error":
        return out(id=number, error={"code": -32603, "message": "Internal error", "data": {"details": "no credit"}})
    elif words == "child":
        child = subprocess.Popen(["sh", "-c", "trap '' HUP; echo $$ > ../child; while :; do sleep 1; done"], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL)
        while not os.path.exists("../child") or not open("../child").read():
            time.sleep(0.02)
        say(f"It has {child.pid}")
    elif words == "crash":
        sys.stderr.write("out of luck\n")
        sys.stderr.flush()
        os._exit(4)
    else:
        for piece in ["GOT ", "**", words, "**"]:
            say(piece)
            time.sleep(0.03)
        keep("agent_message_chunk", f"GOT **{words}**")
    out(id=number, result={"stopReason": reason})


for line in sys.stdin:
    with open("../received.log", "a") as f:
        f.write(line)
    m = json.loads(line)
    number, method, params = m.get("id"), m.get("method"), m.get("params", {})
    if method is None:
        answers[number][1] = m
        answers[number][0].set()
    elif method == "initialize":
        if "garbage" in can:
            print("Welcome!", flush=True)
        if "stuck" in can:
            continue
        capabilities = {k: {} for k, v in [("resume", "resume"), ("systemPrompt", "prompt")] if v in can}
        out(id=number, result={"protocolVersion": 2 if "version" in can else 1, "agentCapabilities": {
            "loadSession": "load" in can, "sessionCapabilities": capabilities}})
    elif method == "session/new" and "signin" in can:
        out(id=number, error={"code": -32000, "message": "Authentication required"})
    elif method == "session/new":
        session = f"s{time.time_ns()}"
        out(id=number, result={"sessionId": session})
    elif method in ("session/load", "session/resume"):
        session = params["sessionId"]
        if method == "session/load":
            old = [json.loads(line) for line in open(f"../{session}.log")]
            if "joined" in can:
                users = [w for kind, w in old if kind == "user_message_chunk"]
                old = [["user_message_chunk", "".join(users)]] + [o for o in old if o[0] != "user_message_chunk"]
            for kind, words in old:
                say(words, kind)
        out(id=number, result={})
    elif method == "session/prompt":
        cancelled.clear()
        words = [part["text"] for part in params["prompt"]]
        for w in words:
            keep("user_message_chunk", w)
        threading.Thread(target=turn, args=(number, words[-1]), daemon=True).start()
    elif method == "session/cancel":
        cancelled.set()
    else:
        out(id=number, error={"code": -32601, "message": "Method not found"})
