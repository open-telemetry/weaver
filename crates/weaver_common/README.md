# Weaver Common

A set of common tools and cross-cutting functions for the Weaver project such
as error management, generic logging infrastructure, diagnostic infrastructure,
and [Virtual Directory (`vdir`)](/docs/vdir.md) resolution (`vdir`).

## Cargo features

Both `remote` (Git and HTTP(S) fetching) and `archives` (ZIP and tar.gz
extraction) are enabled by default. Local directory and path parsing support
remain available with `default-features = false`. Remote archives require both
features. Disabled capabilities return a diagnostic naming the required
feature. Weaver libraries that depend on this crate forward these features,
so local-only consumers can also disable defaults on their direct Weaver
dependencies.
