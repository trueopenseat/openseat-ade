# Loaded by IEx in the ADE; it loads the person's .iex.exs too.
# After an interruption IEx starts anew and loads this file once more.
if !Code.ensure_loaded?(AdePanel) do
defmodule AdePanel do
  @moduledoc false

  # Erlang's line editor stumbles over the control sequences of the other
  # languages, so these are invisible characters.
  # The word shows that a mark is not from what some file or log prints.
  @word System.fetch_env!("ADE_CONSOLE") |> Path.join("door") |> File.read!() |> String.split() |> List.last()
  def mark(name), do: IO.write("\u2063\u2063\u2063#{@word};#{name}\u2063")

  # Messages: the wire format of nanomessage, a pair over TCP. A process of its
  # own holds the connection, because the shell's process may end.
  def open(folder) do
    if !Process.whereis(:ade_panel), do: connect(folder)
  end

  defp connect(folder) do
    [port, key, _] = File.read!(Path.join(folder, "door")) |> String.split()
    parent = self()

    pid =
      spawn(fn ->
        options = [:binary, active: false, packet: :raw]
        {:ok, socket} = :gen_tcp.connect({127, 0, 0, 1}, String.to_integer(port), options)
        :ok = :gen_tcp.send(socket, <<0, "SP", 0, 0, 0x10, 0, 0>>)
        {:ok, _} = :gen_tcp.recv(socket, 8, 5000)
        frame(socket, key)
        send(parent, :ade_open)
        loop(socket)
      end)

    ref = Process.monitor(pid)

    receive do
      :ade_open ->
        Process.register(pid, :ade_panel)

      {:DOWN, ^ref, _, _, _} ->
        IO.puts("The panel cannot be reached; tables do not appear there.")
    end

    Process.demonitor(ref, [:flush])
  end

  defp frame(socket, body), do: :gen_tcp.send(socket, [<<IO.iodata_length(body)::64>>, body])

  defp loop(socket) do
    receive do
      {:message, body} -> if frame(socket, body) == :ok, do: loop(socket)
    end
  end

  def tell(kind, name, body \\ "", more \\ "") do
    head = ["{\"kind\":", json(kind), ",\"name\":", json(name), more, "}\n"]
    if pid = Process.whereis(:ade_panel), do: send(pid, {:message, [head, body]})
    :ok
  end

  defp json(text) do
    text = text |> to_string() |> String.replace(~r/[[:cntrl:]]+/u, " ")
    ["\"", String.replace(text, ["\\", "\""], &("\\" <> &1)), "\""]
  end

  @doc "Reads what was typed, as IEx does, and tells it to the ADE before it runs."
  def parse(input, options, buffer) do
    code = Base.encode16(buffer_text(buffer) <> to_string(input), case: :lower)

    case IEx.Evaluator.parse(input, options, buffer) do
      {:ok, forms, state} ->
        # Told when it runs; until then the line editor may draw the line again.
        told = quote(do: AdePanel.mark("code;" <> unquote(code)))
        {:ok, {:__block__, [], [told, forms]}, state}

      other ->
        mark("more")
        other
    end
  end

  defp buffer_text({text, _}) when is_binary(text) or is_list(text), do: to_string(text)
  defp buffer_text(text) when is_binary(text) or is_list(text), do: to_string(text)
  defp buffer_text(_), do: ""

  @doc "Shows a list of maps or keywords as a table, and anything else as text."
  def view(x, name \\ "view") do
    rows = if Enumerable.impl_for(x) && !is_map(x), do: Enum.take(x, 1001), else: []

    if rows != [] and Enum.all?(rows, &(is_map(&1) or (&1 != [] and Keyword.keyword?(&1)))) do
      rows = Enum.map(rows, &if(is_struct(&1), do: Map.from_struct(&1), else: Map.new(&1)))
      columns = rows |> Enum.flat_map(&Map.keys/1) |> Enum.uniq() |> Enum.sort()
      lines = [columns | for(row <- Enum.take(rows, 1000), do: Enum.map(columns, &Map.get(row, &1)))]
      count = if length(rows) > 1000, do: "the first 1000 rows", else: "#{length(rows)} rows"
      tell("table", "#{name} (#{count})", Enum.map(lines, &csv/1))
    else
      tell("text", name, inspect(x, pretty: true, limit: 10_000))
    end
  end

  defp csv(cells) do
    cells = Enum.map(cells, &["\"", String.replace(cell(&1), "\"", "\"\""), "\""])
    [Enum.intersperse(cells, ","), "\n"]
  end

  defp cell(nil), do: ""
  defp cell(x) when is_binary(x), do: if(String.valid?(x), do: x, else: inspect(x))
  defp cell(x) when is_atom(x) or is_number(x), do: to_string(x)
  defp cell(x), do: inspect(x)

  # The agent's code, as if typed. A macro, so that variables stay in the shell.
  defmacro run(n) do
    mark("start")
    code = System.fetch_env!("ADE_CONSOLE") |> Path.join("#{n}.exs") |> File.read!()
    lines = String.split(code, "\n")

    parts =
      case Code.string_to_quoted!(code, file: "code") do
        {:__block__, _, parts} -> parts
        part -> [part]
      end

    # What stands on one line is one step.
    parts =
      parts
      |> Enum.chunk_by(&line/1)
      |> Enum.map(fn
        [part] -> part
        parts -> {:__block__, [], parts}
      end)

    starts = Enum.map(parts, &line/1)

    steps =
      for {part, i} <- Enum.with_index(parts) do
        from = Enum.at(starts, i)
        to = Enum.at(starts, i + 1) || length(lines) + 1
        text = lines |> Enum.slice((from - 1)..max(from - 1, to - 2)//1) |> Enum.join("\n")
        text = text |> String.trim() |> String.replace("\n", "\n...> ")

        # Modules are made first, because the code after them may need them.
        part =
          if match?({:defmodule, _, _}, part) do
            {value, _} = Code.eval_quoted(part, [], __CALLER__)
            module = elem(value, 1)
            quote(do: unquote(module))
          else
            part
          end

        quote do
          IO.puts(["iex> ", unquote(text)])
          ade_value = unquote(part)
          AdePanel.print(ade_value)
        end
      end

    quote do
      unquote_splicing(steps)
      AdePanel.tell("done", unquote(n), "", ",\"how\":\"ok\"")
      IEx.dont_display_result()
    end
  end

  defp line(part) do
    {_, found} =
      Macro.prewalk(part, nil, fn
        {_, meta, _} = node, found -> {node, min(found, meta[:line])}
        node, found -> {node, found}
      end)

    # Literals do not know their line; they stand with what follows.
    found || 1
  end

  def print(x), do: IO.puts(inspect(x, IEx.inspect_opts()))
end

end

AdePanel.open(System.fetch_env!("ADE_CONSOLE"))
import AdePanel, only: [view: 1, view: 2]
require AdePanel

import_file_if_available("~/.iex.exs")
import_file_if_available(".iex.exs")

IEx.configure(
  parser: {AdePanel, :parse, []},
  default_prompt: "\u2063\u2063\u2063\u2063%prefix(%counter)>",
  alive_prompt: "\u2063\u2063\u2063\u2063%prefix(%node)%counter>"
)

IEx.dont_display_result()
