# OpenSeat ADE

A place to work with a coding agent in the browser. On one side is the agent, in its own terminal. On the other is a panel where it shows you things: differences, diagrams, documents, plots. R and Python consoles in the panel are shared: you and the agent use the same one.

**Status: just started. There is nothing to use yet.**

Planned for the first version:

1. the agent's terminal and the panel
2. a shared R console
3. a shared Python console

It will work with any command-line agent, and run on Linux first. No agent, R or Python is included; it uses the ones you have installed.

## Build

```
cargo build
cargo test
```

The needed Rust version is in `rust-toolchain.toml`.

## Licence

Apache-2.0, see [LICENSE](LICENSE).
