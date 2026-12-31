# Loaded by Python in the ADE instead of the person's PYTHONSTARTUP, which it
# loads too. Standard library only. If IPython is there, it becomes the shell.
# It leaves nothing in the global names.
def _start():
    import ast, atexit, builtins, csv, html, io, json, os, socket, struct, sys, threading, traceback
    from importlib import util

    folder = os.environ.pop("ADE_CONSOLE")
    before = os.environ.pop("ADE_PROFILE_BEFORE", "")
    # Python processes that are started from here are ordinary ones.
    os.environ.pop("PYTHONSTARTUP", None)
    if before:
        os.environ["PYTHONSTARTUP"] = before

    with open(os.path.join(folder, "door")) as f:
        port, key, word = f.read().split()

    def mark(name):
        sys.__stdout__.write(f"\033]777;ade;{word};{name}\a")
        sys.__stdout__.flush()

    # Messages: the wire format of nanomessage, a pair over TCP.
    lock = threading.Lock()
    connection = None

    def frame(body):
        connection.sendall(struct.pack(">Q", len(body)) + body)

    def send(kind, name, body=b"", **more):
        nonlocal connection
        if isinstance(body, str):
            body = body.encode("utf-8", "replace")
        head = json.dumps({"kind": kind, "name": str(name), **more}).encode()
        # The program closes the connection at more.
        if len(head) + 1 + len(body) > 64 << 20:
            raise ValueError("it is larger than 64 MB")
        with lock:
            try:
                if connection:
                    frame(head + b"\n" + body)
            except OSError:
                connection = None

    try:
        connection = socket.create_connection(("127.0.0.1", int(port)), 10)
        connection.sendall(b"\0SP\0\0\x10\0\0")
        with connection.makefile("rb", 0) as f:
            assert len(f.read(8)) == 8
        frame(key.encode())
        connection.settimeout(None)
    except (OSError, ValueError, AssertionError):
        connection = None
        print("The panel cannot be reached; plots do not appear there.")

    def short(text):
        text = " ".join(str(text).split())
        return text if len(text) <= 60 else text[:59] + "…"

    # Plots: matplotlib is told about the panel when it is loaded.
    pages = 0

    def show(*args, **more):
        nonlocal pages
        from matplotlib import pyplot
        from matplotlib._pylab_helpers import Gcf

        try:
            with open(os.path.join(folder, "size")) as f:
                width, height = map(int, f.read().split())
        except (OSError, ValueError):
            width, height = 800, 560
        for manager in Gcf.get_all_fig_managers():
            figure = manager.canvas.figure
            picture = io.BytesIO()
            wide = min(width, height * figure.get_figwidth() / figure.get_figheight())
            figure.savefig(picture, format="png", dpi=2 * wide / figure.get_figwidth())
            titles = [figure.get_suptitle() if hasattr(figure, "get_suptitle") else ""]
            titles += [a.get_title() or a.get_ylabel() for a in figure.axes]
            pages += 1
            title = next((t for t in titles if t), "figure")
            send("plot", short(title), picture.getvalue(), page=pages)
        pyplot.close("all")

    class Panel:
        """Stands before the finders of modules, for two names."""

        busy = False

        def find_spec(self, name, path=None, target=None):
            if name == "ade_panel":
                return util.spec_from_loader(name, self)
            if name != "matplotlib" or self.busy or "MPLBACKEND" in os.environ:
                return None
            self.busy = True
            try:
                spec = util.find_spec(name)
            finally:
                self.busy = False
            if spec and spec.loader:
                run = spec.loader.exec_module

                def exec_module(module):
                    run(module)
                    module.rcParams["backend"] = "module://ade_panel"

                spec.loader.exec_module = exec_module
            return spec

        def create_module(self, spec):
            return None

        def exec_module(self, module):
            from matplotlib.backend_bases import FigureManagerBase
            from matplotlib.backends.backend_agg import FigureCanvasAgg

            module.FigureCanvas = FigureCanvasAgg
            module.FigureManager = FigureManagerBase
            module.show = show

    sys.meta_path.insert(0, Panel())

    # Tables and pages
    def table(x):
        """A table as CSV with its number of rows, or nothing."""
        kind = (type(x).__module__.split(".")[0], type(x).__name__)
        if kind in (("pandas", "DataFrame"), ("pandas", "Series")):
            return x.head(1000).to_csv(), len(x)
        if kind == ("polars", "DataFrame"):
            return x.head(1000).write_csv(), len(x)

    def dictionaries(x):
        """The same for a list of dictionaries."""
        if isinstance(x, (list, tuple)) and any(x) and all(isinstance(row, dict) for row in x):
            names = list(dict.fromkeys(name for row in x[:1000] for name in row))
            text = io.StringIO()
            lines = csv.writer(text)
            lines.writerow(names)
            lines.writerows([row.get(name) for name in names] for row in x[:1000])
            return text.getvalue(), len(x)

    def variable(x):
        names = (k for k, v in list(names_of().items()) if v is x and k[0] != "_")
        return next(names, None)

    def rich(x, name=None, everything=False):
        try:
            name = short(name or variable(x) or getattr(x, "name", None) or type(x).__name__)
            found = table(x) or everything and dictionaries(x)
            if found:
                rows = "the first 1000 of %d rows" if found[1] > 1000 else "%d rows"
                return send("table", f"{name} ({rows % found[1]})", found[0])
            if isinstance(x, type):
                return None
            if type(x).__module__.startswith("plotly.") and hasattr(x, "to_html"):
                return send("html", name, x.to_html(include_plotlyjs=True))
            if hasattr(x, "savefig") and "matplotlib" in type(x).__module__:
                return show() if everything else None
            if callable(getattr(x, "_repr_html_", None)) and (page := x._repr_html_()):
                return send("html", name, page)
            if callable(getattr(x, "_repr_png_", None)) and (picture := x._repr_png_()):
                return send("plot", name, picture)
            if everything:
                send("text", name, x if isinstance(x, str) else repr(x))
        except Exception as e:
            print(f"This could not be shown in the panel: {e}")

    def view(x, name=None, data=None):
        """Show a table, a figure or anything else in the panel.

        If x is the text of an HTML page, data can be a dict of arrays. The page
        gets the bytes of each with: await ade.data("NAME")
        """
        if name is None:
            line = traceback.extract_stack(limit=2)[0].line or ""
            name = variable(x) or line or None
        if data is not None:
            if not isinstance(x, str):
                raise TypeError("only a page takes data, as HTML text")
            data = {str(k): memoryview(v).tobytes() for k, v in data.items()}
            body = b"".join([x.encode("utf-8", "replace"), *data.values()])
            return send("html", short(name or "page"), body, data=[(k, len(v)) for k, v in data.items()])
        rich(x, name, True)

    # The agent's code, as if typed: each statement in turn, up to the first error.
    shell = None
    main = sys.modules["__main__"].__dict__

    def names_of():
        return shell.user_ns if shell else main

    def shown(x):
        if x is None:
            return
        builtins._ = x
        if shell:
            print(shell.display_formatter.format(x, include=["text/plain"])[0].get("text/plain", repr(x)))
        else:
            print(repr(x))
        rich(x)

    def run(n):
        how, hook = "stopped", sys.displayhook
        file = os.path.join(folder, f"{n}.py")
        try:
            # An interruption may come right after this.
            mark("start")
            sys.displayhook = shown
            with open(file, encoding="utf-8") as f:
                code = f.read()
            if shell:
                code = shell.transform_cell(code)
                with open(file, "w", encoding="utf-8") as f:
                    f.write(code)
            lines, done = code.splitlines(), 0
            for part in ast.parse(code, file).body:
                first = min([part.lineno] + [d.lineno for d in getattr(part, "decorator_list", [])])
                for i in range(max(first, done + 1), part.end_lineno + 1):
                    print(">>> " if i == first else "... ", lines[i - 1], sep="")
                done = max(done, part.end_lineno)
                exec(compile(ast.Interactive([part]), file, "single"), names_of())
            how = "ok"
        except KeyboardInterrupt:
            print("KeyboardInterrupt")
        except SystemExit:
            raise
        except BaseException as e:
            how = "error"
            # Without the frames of this file.
            trace = e.__traceback__
            while trace and trace.tb_frame.f_code.co_filename != file:
                trace = trace.tb_next
            text = traceback.format_exception(type(e), e, trace)
            print("".join(text).replace(file, "<code>"), end="")
        finally:
            sys.displayhook = hook
            sys.stdout.flush()
            sys.stderr.flush()
            send("done", n, how=how)

    builtins._ade = run
    builtins.view = view

    print(f"Python {sys.version.split()[0]} in {sys.prefix}", end="")
    if util.find_spec("IPython"):
        from IPython import version_info
        from IPython.terminal.ipapp import TerminalIPythonApp
        from IPython.terminal.prompts import Prompts
        from traitlets.config import Config

        print(", IPython", ".".join(map(str, version_info[:3])))

        os.environ.pop("PYTHON_BASIC_REPL", None)
        fresh = False

        class Marked(Prompts):
            def in_prompt_tokens(self):
                # Also asked for when the same prompt is drawn again, as it is
                # right after the start. A call of the agent may wait by then,
                # and a second mark would say that it failed.
                nonlocal fresh
                if fresh:
                    fresh = False
                    mark("ready")
                return super().in_prompt_tokens()

        config = Config()
        config.TerminalInteractiveShell.prompts_class = Marked
        config.TerminalInteractiveShell.confirm_exit = False
        config.TerminalIPythonApp.display_banner = False
        app = TerminalIPythonApp.instance(config=config)
        app.initialize([])
        shell = app.shell

        def started(info):
            # The line editor draws a lot; this is what was typed.
            mark("code;" + (info.raw_cell or "").encode("utf-8", "replace").hex())

        def asks(ask=shell.prompt_for_code):
            nonlocal fresh
            fresh = True
            return ask()

        def ended(result):
            if result.result is not None:
                rich(result.result)

        shell.prompt_for_code = asks
        shell.events.register("pre_run_cell", started)
        shell.events.register("post_run_cell", ended)
        app.start()
        atexit._run_exitfuncs()
        sys.stdout.flush()
        os._exit(0)

    print()

    class Prompt:
        # \001 and \002 tell the line editor that the mark takes no room.
        def __init__(self, name, text):
            self.text = f"\001\033]777;ade;{word};{name}\a\002{text}"

        def __str__(self):
            # Python chooses its line editor by this after the start file.
            os.environ.pop("PYTHON_BASIC_REPL", None)
            return self.text

    def hook(x, plain=sys.displayhook):
        plain(x)
        if x is not None:
            rich(x)

    sys.ps1 = Prompt("ready", ">>> ")
    sys.ps2 = Prompt("rest", "... ")
    sys.displayhook = hook
    if before:
        with open(before, encoding="utf-8") as f:
            exec(compile(f.read(), before, "exec"), main)


_start()
del _start
