# Check and package a local CUE registry

The CUE path is experimental. Use it with a local V2 registry that has scalar attributes and counters. Use the YAML path for other registries.

Put CUE 0.18.0 on PATH before you use `--cue-file`. The YAML path does not need CUE. The CUE path does not load modules from a registry.

Use the commands from the root of the Weaver checkout. The example uses `--skip-policies` on both paths. Use YAML if you need the existing policy checks.

## Check both inputs

```sh
weaver registry check --v2 --skip-policies -r tests/cue_registry/provider
weaver registry check --v2 --skip-policies --cue-file tests/cue_registry/provider.cue
```

## Make both packages

```sh
weaver registry package --v2 --skip-policies -r tests/cue_registry/provider \
  --resolved-registry-uri resolved.yaml -o yaml-package
weaver registry package --v2 --skip-policies --cue-file tests/cue_registry/provider.cue \
  --resolved-registry-uri resolved.yaml -o cue-package
```

Both commands use the same V2 resolver and package writer. Each package contains `manifest.yaml` and `resolved.yaml`. A YAML registry can import either package.

## Import both packages

Use the same consumer registry for both commands. Change only the local package path for the provider schema URL.

```sh
for path in yaml cue; do
  printf '[resolve.schema_url_overrides]\n"https://demo.example/provider/1.0.0" = "%s/%s-package"\n' \
    "$PWD" "$path" > "$path-consumer.toml"
  weaver --config "$path-consumer.toml" registry package --v2 --skip-policies \
    -r tests/cue_registry/consumer --resolved-registry-uri resolved.yaml \
    -o "$path-consumer-package"
done
```

In both outputs, `demo.orders` has the required integer attribute `demo.order.items`. Both outputs retain the provider schema URL.

## Run the test

```sh
cargo test --locked --test registry_cue -- --include-ignored
```

The test imports `demo.orders` from both packages. It compares the package data and the provider schema URL.

The test also adds `type: string` to a reference to the integer attribute. Weaver rejects this change on both paths. It does not write a package.
