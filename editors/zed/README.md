# Witchy in Zed

The Witchy extension recognizes `.wy` files and starts `witchy-lsp`. The
server provides syntax highlighting and completes scoped variables and parameters, functions, types, exported
symbols from direct imports, and members of many explicitly typed values. It
also provides declaration hover and go-to-definition. It uses the compiler's
lexer with a lightweight index so it can work on incomplete buffers without
running a build or proof check. Type inference is limited, and registry-package
imports have no completion support yet.

From the repository root, build the server and put it on your shell's PATH.

```sh
mbx build --locked --manifest-path tools/witchy-lsp/Cargo.toml
install -m 755 tools/witchy-lsp/target/debug/witchy-lsp ~/.local/bin/witchy-lsp
```

In Zed, run `zed: install dev extension` from the command palette and choose
`editors/zed`. Zed builds the extension with Cargo for `wasm32-wasip2`.
If Zed cannot find the server on PATH, set `lsp.witchy-lsp.binary.path` to the
absolute path to `witchy-lsp` in Zed settings. Set
`lsp.witchy-lsp.binary.env.WITCHY_LIBRARY` to the checkout's `witchyc/library`
directory to enable standard-library definition navigation in other projects.

Enable Witchy highlighting in Zed's settings. The extension uses semantic
tokens supplied by the language server.

```json
{
  "languages": {
    "Witchy": {
      "semantic_tokens": "full"
    }
  }
}
```

For Copilot inline suggestions, choose GitHub Copilot as Zed's edit prediction
provider and sign in using the Copilot icon in the status bar.
[Zed's Copilot setup](https://zed.dev/docs/ai/edit-prediction#github-copilot)

Run the editor protocol test from the repository root.

```sh
mbx test --locked --manifest-path tools/witchy-lsp/Cargo.toml
```
