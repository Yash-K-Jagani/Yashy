# Calling a Yashy library from another language

`mathx.ya` is one small Yashy library. Each subdirectory holds the bridge
`yashyc bridge` generates for it and a caller in that host language. The
bridges cover the scalar ABI (`int`, `bool`, `double`, raw pointer, `void`);
a function outside it is named unbridged in the generated file. The checked-in
bridges are held honest by `--test bridge` (`--check`), so regenerate them
with the commands below after changing `mathx.ya`.

Build the shared library once, from the repository root:

```text
yashyc build examples/interop/mathx.ya --emit=cdylib -o libmathx.dll
```

(On Linux and macOS the output is `libmathx.so` / `libmathx.dylib`.)

## Ruby (Fiddle)

```text
ruby examples/interop/ruby/call.rb examples/interop/libmathx.dll
```

## Go (cgo)

Unix links the shared object with `-lmathx`. Windows links an import library
instead, built from the export list with `dlltool`:

```text
rem in examples/interop/go, with libmathx.dll copied beside main.go:
dlltool -d mathx.def -l libmathx.dll.a
go run .
```

where `mathx.def` is:

```text
LIBRARY libmathx
EXPORTS
    yashy_fn_is_even
    yashy_fn_negate
    yashy_fn_twice
```

## .NET (P/Invoke)

```text
dotnet build examples/interop/dotnet/app.csproj -c Release -o out
copy libmathx.dll examples/interop/dotnet/out/
dotnet examples/interop/dotnet/out/app.dll
```

Regenerate any bridge with:

```text
yashyc bridge --host ruby   --out examples/interop/ruby   examples/interop/mathx.ya
yashyc bridge --host go     --library mathx    --out examples/interop/go     examples/interop/mathx.ya
yashyc bridge --host dotnet --library libmathx --out examples/interop/dotnet examples/interop/mathx.ya
```
