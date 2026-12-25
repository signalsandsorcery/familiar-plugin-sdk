# Notes for agents and contributors

The extension SDK: a processor ABI, an instrument ABI with a graph node for it, and panel permission checks.

Read [README.md](README.md) first: it says what exists today and what is planned. Do not use or document a planned API.

## Rules

- **No unsafe code.** Every crate forbids it.
- **The audio callback never allocates, frees, locks, waits or makes a system call.** Build what it needs beforehand and hand it over.
- **The ABI has a version.** A change to its layout raises the version, and the check refuses a processor built for another one.
- **Least privilege.** A panel gets only the methods and events that it lists.
- **A change comes with the test that fails without it.**

## Before you push

```sh
cargo test --locked --workspace
```

This repository has no CI yet, so run them yourself before you push.

`familiar-leyline-instrument` uses [leyline-audio-graph](https://github.com/signalsandsorcery/leyline-audio-graph) at the commit named in its `Cargo.toml`. Cargo fetches it, so one clone of this repository is enough.
