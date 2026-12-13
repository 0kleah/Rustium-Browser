# Patched dependencies

`boa_ast` and `boa_engine` are copies of version 0.22.0 of the [Boa](https://github.com/boa-dev/boa) JavaScript
engine, which is licensed `Unlicense OR MIT`. Tests are left out. Rustium changes them only to make large
bundled scripts load faster and use less memory. Each change is marked with a `Rustium:` comment:

- Scopes look names up by hash instead of comparing every name (`boa_ast/src/scope.rs`).
- Function bodies are shared instead of deep-copied when listing declarations (`boa_ast/src/statement_list.rs`).
- All uses of a name share one string (`boa_ast/src/lib.rs`).
- Property caches are allocated when an access first runs (`boa_engine/src/vm/inline_cache`).
