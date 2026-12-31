# Loaded by Julia in the ADE after the person's startup.jl. Standard library only.
module AdePanel_

import REPL
using Sockets: connect

const folder = pop!(ENV, "ADE_CONSOLE")
delete!(ENV, "ADE_PROFILE_BEFORE")
const door = readlines(joinpath(folder, "door"))
const guard = ReentrantLock()

mark(name) = (write(stdout, "\e]777;ade;", door[3], ";", name, "\a"); flush(stdout))

# Messages: the wire format of nanomessage, a pair over TCP.
frame(io, body) = (write(io, hton(UInt64(length(body))), body); flush(io))
const connection = Ref{Any}(nothing)
try
    io = connect("127.0.0.1", parse(Int, door[1]))
    write(io, UInt8[0, 0x53, 0x50, 0, 0, 0x10, 0, 0])
    length(read(io, 8)) == 8 || error()
    frame(io, codeunits(door[2]))
    connection[] = io
catch
    println("The panel cannot be reached; plots do not appear there.")
end

function send(kind, name, body = UInt8[]; more = "")
    connection[] === nothing && return
    head = string("{\"kind\":", json(kind), ",\"name\":", json(name), more, "}\n")
    try
        lock(() -> frame(connection[], vcat(codeunits(head), Vector{UInt8}(body))), guard)
    catch
        connection[] = nothing
    end
    return
end
json(x) = string('"', replace(replace(string(x), r"[[:cntrl:]]+" => " "), "\\" => "\\\\", "\"" => "\\\""), '"')

short(x) = (x = join(split(x), " "); length(x) > 60 ? string(first(x, 59), "…") : x)

# What is shown richly goes to the panel; text goes to the terminal as always.
struct Panel <: AbstractDisplay end
const pages = Ref(0)
const running = Ref("")

content(mime, x) = Base.invokelatest() do
    io = IOBuffer()
    show(IOContext(io, :limit => true, :displaysize => (1000, 200)), MIME(mime), x)
    take!(io)
end

function Base.display(d::Panel, x)
    name = isempty(running[]) ? string(nameof(typeof(x))) : running[]
    can(mime) = Base.invokelatest(showable, MIME(mime), x)
    for mime in ("image/png", "image/svg+xml")
        if can(mime)
            pages[] += 1
            return send("plot", name, content(mime, x); more = ",\"page\":$(pages[]),\"mime\":\"$mime\"")
        end
    end
    can("text/html") && send("html", name, content("text/html", x))
    # The next display, the one of the terminal, takes over.
    throw(MethodError(display, (d, x)))
end

# The agent's code, as if typed: each expression in turn, up to the first error.
function run_code(n)
    mark("start")
    how = "stopped"
    try
        code = read(joinpath(folder, "$n.jl"), String)
        parts, at = Tuple{String,Any}[], 1
        while at <= ncodeunits(code)
            part, next = Meta.parse(code, at)
            if Meta.isexpr(part, (:incomplete, :error))
                e = part.args[1]
                throw(e isa Exception ? e : ErrorException("syntax: $e"))
            end
            part === nothing || push!(parts, (replace(strip(code[at:prevind(code, next)]), r"^(\s*#.*\n)+" => ""), part))
            at = next
        end
        for (text, part) in parts
            println("julia> ", replace(text, "\n" => "\n       "))
            running[] = short(text)
            value = Core.eval(Main, REPL.softscope(part))
            value === nothing || endswith(text, ';') || Base.invokelatest(display, value)
        end
        how = "ok"
    catch e
        if !(e isa InterruptException)
            how = "error"
            trace = stacktrace(catch_backtrace())
            own = findfirst(f -> f.func === :run_code, trace)
            trace = filter(f -> f.func !== :eval, trace[1:something(own, length(trace) + 1)-1])
            e isa Meta.ParseError && empty!(trace)
            printstyled("ERROR: "; color = :red, bold = true)
            Base.invokelatest(showerror, stdout, e, trace)
            println()
        else
            println("Interrupted")
        end
    finally
        running[] = ""
        flush(stdout)
        send("done", n; more = ",\"how\":\"$how\"")
    end
    return
end

# The line editor draws a lot, so what was typed is told apart.
function typed(ast)
    text = try
        last = Base.active_repl.interface.modes[1].hist.history[end]
        # Since Julia 1.13 it is more than the text.
        last isa AbstractString ? last : last.content::AbstractString
    catch
        string(ast)
    end
    mark(string("code;", bytes2hex(codeunits(text))))
    ast
end

function prompt(repl, before)
    if !any(d -> d isa Panel, Base.Multimedia.displays)
        pushdisplay(Panel())
    end
    # Also asked for when the prompt is drawn again. Only an empty one is free.
    empty = try
        REPL.LineEdit.buffer(repl.mistate).size == 0
    catch
        true
    end
    empty && mark("ready")
    before isa Function ? before() : before
end

atreplinit() do repl
    if !isdefined(repl, :interface)
        repl.interface = REPL.setup_interface(repl)
    end
    main = repl.interface.modes[1]
    before = main.prompt
    main.prompt = () -> prompt(repl, before)
    pushfirst!(REPL.repl_ast_transforms, typed)
end

println("Julia ", VERSION, " in ", dirname(Sys.BINDIR))
end

const _ade = AdePanel_.run_code
