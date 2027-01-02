# Validate plugin manifests

Run validation before installing a plugin or as a CI step.

```sh
hexu plugins validate ./my-plugin
hexu plugins validate ./my-plugin/paseo-plugin.json
hexu plugins validate ./plugins --json
hexu plugins validate
```

A directory with a manifest is checked as one plugin. Otherwise, the command checks manifests in its immediate child directories. With no path, it checks the selected daemon home's `plugins` folder. Use `--home` to select a different daemon home.

Provide an `id`, a display `name`, and a string `version`, including when validating an older manifest. Source packages need a conventional server or client entry file. WASM packages must specify ABI 1 and a server or UI module. Package files referenced by the manifest must exist within the plugin directory. Media may also use HTTPS URLs.

Optional `permissions` and `capabilities` are arrays of strings. The command checks names against the daemon RPC permission and provider capability catalogs. An optional `settings` object can describe property types, required properties and array items with JSON Schema keywords. These declarations are validation metadata. The daemon enforces permissions and settings through its runtime contracts.

With `--json`, standard output contains one report with `valid`, `checked`, and `diagnostics`. Each diagnostic includes the manifest path, JSON Pointer, severity, message, and fix hint. An empty pointer identifies the whole manifest. Validation errors exit with status 1. Warnings allow the command to succeed.
