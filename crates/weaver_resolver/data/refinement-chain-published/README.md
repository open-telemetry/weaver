Published refinement chain: `base_published` defines the signals, `mid_published`
refines them (packaged against `base_published`), and the leaf registries refine
`mid`. `leaf` declares only `mid_published` and fails because the base signals are
not available; `leaf_with_base` also declares `base_published` and resolves.

`base_published` and `mid_published` are generated with `weaver registry package --v2`.
