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

## Java (JNI)

The bridge is a Java class plus a generated C stub. Build the stub against
the Yashy shared library, then run with the library directory on
`java.library.path`:

```text
javac -d examples/interop/java examples/interop/java/YashyBridge.java examples/interop/java/Main.java
cc -shared -fPIC -I"$JAVA_HOME/include" -I"$JAVA_HOME/include/<platform>" \
  examples/interop/java/yashy_bridge_jni.c -L. -lmathx -o libyashybridgejni.so
java -Djava.library.path=. -cp examples/interop/java Main
```

On Windows the stub links an import library built with `dlltool` (as for
Go), and the shim file is `yashybridgejni.dll`.

## Lua (C module)

```text
cc -shared -fPIC -I"<lua-include>" examples/interop/lua/yashy_bridge_lua.c \
  -L. -lmathx -o yashy_bridge.so
lua examples/interop/lua/call.lua
```

On Windows the output is `yashy_bridge.dll` and Lua's import library joins
the link. Run the script from the directory holding both libraries.

## Node (`node:ffi`)

Uses Node's built-in FFI (no package to install):

```text
node examples/interop/node/call.cjs examples/interop/libmathx.dll
```

## PHP (FFI)

```text
php -dextension=ffi examples/interop/php/call.php examples/interop/libmathx.dll
```

Regenerate any bridge with:

```text
yashyc bridge --host ruby   --out examples/interop/ruby   examples/interop/mathx.ya
yashyc bridge --host go     --library mathx    --out examples/interop/go     examples/interop/mathx.ya
yashyc bridge --host dotnet --library libmathx --out examples/interop/dotnet examples/interop/mathx.ya
yashyc bridge --host java   --library yashybridgejni --out examples/interop/java examples/interop/mathx.ya
yashyc bridge --host lua    --out examples/interop/lua examples/interop/mathx.ya
yashyc bridge --host node   --out examples/interop/node examples/interop/mathx.ya
yashyc bridge --host php    --out examples/interop/php examples/interop/mathx.ya
```
