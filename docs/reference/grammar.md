# Surface grammar

This page states the syntax the parser accepts. It is written by hand and pinned
by two tests rather than by a promise: every reserved spelling in the lexer's
vocabulary must appear in backticks below
(`crates/yashy-driver/tests/reference.rs::every_reserved_spelling_is_named_below`),
and every section names a corpus that exists
(`crates/yashy-driver/tests/docs.rs::every_reference_section_names_a_corpus`).
A spelling added to the lexer fails the first test until this page names it, so
the vocabulary and the page cannot drift apart unnoticed. A sample's fate is
pinned the same way: the `yashy` block under a section must be the program that
section's corpus link names
(`::every_grammar_sample_is_the_program_its_corpus_names`).

A form this page does not list is not part of the language. Where the parser
refuses a form deliberately, the section says which diagnostic names it.

## Lexical structure

Source is UTF-8 text. Whitespace separates tokens and is otherwise
insignificant. A line comment starts with `//` and runs to the end of the line;
a block comment starts with `/*` and ends at the first `*/`, so comments do not
nest. A doc comment is `///` followed by the documentation text. It is a token,
not trivia: a run of them attaches to the item below and reaches `yashyc doc`,
and a doc run above end-of-file is refused with
[E2100](../errors/E2100.md).

An identifier starts with a letter or `_` and continues with letters, digits and
`_`; the spelling `_` on its own is the wildcard pattern, never a binding. A
keyword is a word the lexer reserves and cannot be a binding name, though a
module path and a type name may use one as a segment (`std.io`, `io.Error`).

The literal forms are the integer `42`, the float `3.5`, the string `"text"`
with `${ ... }` interpolation, the character `'A'`, and the booleans `true` and
`false`. There is no null literal: a missing value is `Option`, never a
sentinel. A string is not a pattern.

Corpus: [grammar.rs](../../crates/yashy-lexer/src/grammar.rs),
[lex.rs](../../crates/yashy-lexer/tests/lex.rs).

## Reserved words

The lexer's keyword list is closed: a word not in this table is an identifier.

| Class | Words |
|---|---|
| declarations | `fn` `type` `crate` `struct` `enum` `object` `trait` `impl` `macro` `import` `extern` `const` `let` |
| modifiers | `pub` `pure` `io` `unsafe` `async` `repr` `cfg` |
| control | `if` `else` `for` `while` `in` `switch` `case` `default` `break` `continue` `return` `defer` `await` `move` `as` |
| contracts | `requires` `ensures` `invariant` |
| operators as words | `and` `or` `not` `is` `matches` |
| literals | `true` `false` |
| removed | `var` |

`var` is still reserved so that `var x = 1;` is refused with "`var` was
removed: use `let`" instead of a generic parse error. It is not part of the
language.

Corpus: [token.rs](../../crates/yashy-lexer/src/token.rs),
[parse.rs](../../crates/yashy-parser/tests/parse.rs).

## Delimiters and operators

These spellings group tokens and combine values. The lexer's punctuation table
is the closed set; an operator added there must be named here.

- Grouping: `(` `)` `{` `}` `[` `]`.
- Separation: `,` `;` `:` `::` `:=` `.` `@` `$`.
- Width and shape: `..` `...` `->` `=>` `?`.
- Arithmetic: `+` `-` `*` `/` `%`.
- Comparison: `==` `!=` `<` `<=` `>` `>=`.
- Logical: `&&` `||` `and` `or` `not` `!`.
- Bitwise: `&` `|` `^` `~` `<<` `>>`.
- Assignment: `=` `+=` `-=` `*=` `/=` `%=` `&=` `|=` `^=` `<<=` `>>=`.
- Word operators: `as` `move` `matches` `is` `in`.

Corpus: [token.rs](../../crates/yashy-lexer/src/token.rs),
[expressions.rs](../../crates/yashy-parser/tests/expressions.rs).

## Items

```text
program   := item*
item      := `import` path `;`
           | `type` Name `=` type `;`
           | `struct` Name type_params? derive? `{` field (`,` field)* `,`? `}`
           | `enum` Name type_params? derive? `{` variant (`,` variant)* `,`? `}`
           | `object` Name type_params? `{` member* `}`
           | `trait` Name type_params? `{` method_sig* `}`
           | `impl` (Trait `for`)? type type_params? `{` fn* `}`
           | `fn` Name type_params? `(` params? `)` (`->` type)? clauses? block
           | `const` `fn` Name `(` params? `)` (`->` type)? block
           | `macro` Name `{` macro_arm* `}`
           | `extern` STRING? (`link` STRING)? (`{` extern_decl* `}` | extern_decl)
           | `pub` item | `pure` item | `io` item | `unsafe` item | `async` item
           | `cfg` `(` cfg `)` item
           | `repr` `(` `C` `)` type
field     := (`pub`)? ident `:` type
variant   := Name | Name `(` type (`,` type)* `)` | Name `{` field (`,` field)* `}`
member    := field | fn
params    := param (`,` param)*
param     := type ident | `self` | `self` `:` `*mut` type
macro_arm := tokens `=>` `{` tokens `}`
extern_decl := `unsafe` `fn` Name `(` params? `)` (`->` type)? (`link_name` STRING)? `;`
clauses   := (`requires` expr | `ensures` expr)*
derive    := `derive` `(` Name (`,` Name)* `)`
```

A function parameter writes its type first (`int x`); `x: int` is
[E0109](../errors/E0109.md). A struct declares at least one field and an enum at
least one variant. A variant payload is positional (`Circle(int)`) or named
(`Rect { w: float }`), and the two are different shapes rather than one shape
with an optional name. `derive(Debug)` is a clause after the name, not an
attribute. `repr(C)` applies only to a type with a layout, so `repr(C) fn` is
[E0106](../errors/E0106.md). An `extern` declaration must say `unsafe`, and
`...` is legal only as its last parameter ([E0902](../errors/E0902.md)).

```yashy
type Meters = int;

struct Point {
    x: int,
    y: int,
}

enum Shape {
    Dot,
    Circle(int),
    Rect { w: int, h: int },
}

trait Area {
    fn area(self) -> int;
}

impl Area for Point {
    fn area(self) -> int {
        return self.x * self.y;
    }
}

object Counter {
    value: int,
    fn new(int start) -> Counter {
        return Counter { value: start };
    },
    fn bump(self: *mut Counter) {
        self[0].value = self[0].value + 1;
    },
    fn get(self) -> int {
        return self.value;
    },
}

pub pure fn distance_squared(Point a, Point b) -> int {
    let int dx = a.x - b.x;
    let int dy = a.y - b.y;
    return dx * dx + dy * dy;
}

fn classify(Shape s) -> int {
    return switch s {
        case Dot { 0 }
        case Circle(r) { r }
        case Rect { w: w, h: h } { w * h }
    };
}

fn main() {
    let Meters m = 5;
    let Point p = Point { x: 3, y: 4 };
    let Counter c = Counter.new(0);
    c.bump();
    print(m);
    print(distance_squared(p, p));
    print(p.area());
    print(c.get());
    print(classify(Shape.Circle(2)));
}
```

Corpus: [items.rs](../../crates/yashy-parser/src/items.rs),
[items.ya](../../crates/yashy-driver/tests/programs/ref_items.ya).

## Declarations and statements

```text
block     := `{` statement* `}`
statement := `let` binding `;`
           | `const` binding `;`
           | `let` pattern `=` expr (`else` block)? `;`
           | `const` pattern `=` expr `;`
           | ident `:=` expr `;`
           | `return` expr? `;`
           | `if` ... | `while` ... | `for` ... | `switch` ... | `while` `let` ...
           | `break` label? `;` | `continue` label? `;`
           | `defer` block
           | `cfg` `(` cfg `)` block
           | `arena` block | `scope` block
           | ident `:` (`for` | `while`) ...
           | expr `;`
binding   := type ident `=` expr | ident `=` expr
```

`let int x = 5;` and `const string name = "x";` declare with the type first,
and without a type the initialiser infers it; `let x: int = 5;` is
[E0109](../errors/E0109.md). A pattern in `let`, `const` and `for` must be
irrefutable, and a refutable one is [E0100](../errors/E0100.md) with the fix
"use `switch`". `if` takes an optional `:=` binding before its condition, and
`if let` chains with `&&`: `if let Some(v) = a && let Some(w) = b { .. }`.
`while let` has the same pattern form. A `for` head is a range (`for i in
0..n`), an iterable (`for x in xs`), or an indexed iterable (`for i, x in xs`).
A label is `name:` before `for` or `while`, and `break` and `continue` name it.

```yashy
fn main() {
    let int total = 0;
    const int limit = 3;
    for i in 0..limit {
        total += i;
    }
    const pair = [10, 20];
    for i, value in pair {
        total += i * value;
    }
    let Option[int] maybe = Some(1);
    let Option[int] other = Some(2);
    if let Some(v) = maybe && let Some(w) = other {
        total += v + w;
    }
    let int n = total;
    while n > 0
        invariant n >= 0
    {
        if n == 3 {
            n -= 1;
            continue;
        }
        n -= 1;
    }
    switch total {
        case 0 { print(0); }
        case 1 | 2 { print(1); }
        default { print(total); }
    }
}
```

Corpus: [stmts.rs](../../crates/yashy-parser/src/stmts.rs),
[stmts.ya](../../crates/yashy-driver/tests/programs/ref_stmts.ya).

## Expressions and precedence

The ladder is, from loosest to tightest:

```text
or          := and ((`||` | `or`) and)*
and         := bitor ((`&&` | `and`) bitor)*
bitor       := bitxor (`|` bitxor)*
bitxor      := bitand (`^` bitand)*
bitand      := equality (`&` equality)*
equality    := range ((`==` | `!=` | `<` | `<=` | `>` | `>=`) range)*
range       := shift (`..` `=`? shift)?
shift       := add ((`<<` | `>>`) add)*
add         := mul ((`+` | `-`) mul)*
mul         := unary ((`*` | `/` | `%`) unary)*
unary       := (`-` | `!` | `not` | `~`) unary | cast
cast        := move (`as` type)*
move        := `move` postfix | postfix
postfix     := primary (`.` ident | `[` expr `]` | `(` args `)` | `?`
                       | `.await` | `::` ident | `[` expr `..` expr `]`)*
primary     := literal | path | `(` expr `,` ... `)` | `[` elements `]`
             | `{` key `:` value `for` pattern `in` iterable `if`? `}`
             | `switch` ... | `unsafe` block | `unsafe` call | lambda
```

`a < b <= c` is one comparison chain, not two comparisons, and a chain that
mixes `==` or `!=` into it is [E0101](../errors/E0101.md). `needle in
container` is membership at comparison precedence and does not chain. `x
matches PAT` is a boolean pattern test, and `x is P` (or `x is not P`) is an
identity test for a pointer and a variant test otherwise; both are sugar the
checker lowers, and neither adds a runtime operator. `a[0..2]` is a view, not an
index of a range value. A named argument is `name: value` inside a call, and a
name that matches no parameter is [E0701](../errors/E0701.md). A trailing block
is the last argument, so `xs.map { |int x| ... }` is a call with one lambda
argument. A lambda is `|int x| -> int { .. }` or `|| { .. }` for no parameters.

```yashy
fn twice(fn(int) -> int f, int x) -> int {
    return f(f(x));
}

fn min_max(int a, int b) -> (int, int) {
    if a < b {
        return (a, b);
    }
    return (b, a);
}

fn main() {
    let int a = 1 + 2 * 3;
    let bool b = a > 1 && a < 100;
    let int c = -a % 5;
    let int d = a << 2;
    let (int, int) pair = min_max(a, c);
    let (lo, hi) = pair;
    let []int values = []int { lo, hi };
    let int first = switch values[0] {
        case Some(v) { v }
        case None { 0 }
    };
    defer { values.free(); }
    const grid = [1, 2, 3, 4];
    let head = grid[0..2];
    let int mapped = twice(|int x| -> int { return x + 1; }, first);
    let int sum = 0;
    const nums = [1, 2, 3];
    for value in nums {
        sum += value;
    }
    let string text = "sum=${sum}";
    print(text);
    print(mapped);
    print(head.len());
    print(b);
    print(d);
}
```

Corpus: [exprs.rs](../../crates/yashy-parser/src/exprs.rs),
[expressions.ya](../../crates/yashy-driver/tests/programs/ref_exprs.ya).

## Patterns

```text
pattern   := primary (`|` primary)*
primary   := `_` | ident | ident `@` pattern
           | `(` pattern (`,` pattern)* `,`? `)`
           | `[` element (`,` element)* `,`? `]`
           | ident `(` pattern (`,` pattern)* `)`
           | ident `{` (ident `:` pattern) (`,` ident `:` pattern)* (`,` `..`)? `}`
           | Name (`.` Name)*
           | literal | literal `..` `=`? literal
element   := pattern | `..` ident?
```

A lowercase name binds and an uppercase name is a variant, so a variant is
written `Circle(r)` in a pattern and `Shape.Circle(2)` in an expression.
`Point { x: p }` always writes `field: binding`, never the shorthand. `..` in a
struct pattern matches the fields not written, and `[first, .., last]` stands
for the run between the written elements; two `..` in one array pattern is
[E0606](../errors/E0606.md). A range pattern needs two `int` or two `char`
bounds with the lower first, otherwise [E0602](../errors/E0602.md). Every
alternative of an or-pattern binds the same names with the same types
([E0500](../errors/E0500.md) otherwise), and a `switch` must be exhaustive
([E0600](../errors/E0600.md)).

```yashy
enum Shape {
    Circle(int),
    Rect { w: int, h: int },
    Dot,
}

struct Point {
    x: int,
    y: int,
}

fn classify(Shape s) -> int {
    return switch s {
        case Circle(r) if r > 10 { 2 }
        case Circle(r) { r }
        case Rect { w: w, h: h } { w * h }
        case Dot { 0 }
    };
}

fn main() {
    let Point p = Point { x: 1, y: 2 };
    let Point { x: x, .. } = p;
    const triple = [1, 2, 3];
    let [first, .., last] = triple;
    let whole @ [left, .., right] = triple;
    let int grade = 7;
    switch grade {
        case 0..=5 { print(0); }
        case 6 | 7 | 8 { print(1); }
        default { print(2); }
    }
    print(classify(Shape.Circle(3)));
    print(x + first + last + whole.len() + left + right);
}
```

Corpus: [patterns.rs](../../crates/yashy-parser/tests/patterns.rs),
[patterns.ya](../../crates/yashy-driver/tests/programs/ref_patterns.ya).

## Types

```text
type      := `(` `)` | `(` type (`,` type)* `)`
           | name (`[` (type | INT) (`,` (type | INT))* `]`)?
           | `*` (`mut` | `const`)? type
           | `[` `]` type | `[` type `]` | `[` type `;` INT `]`
           | `fn` `(` (type (`,` type)*)? `)` (`->` type)?
name      := ident (`.` ident)*
```

`()` is the unit type, `[]T` a growable array, `[T]` a view and `[T; N]` a
fixed array; `*mut T` and `*const T` are pointers, and a bare `*T` is a C
pointer. The primitive and compiler-known names are `int`, `float`, `bool`,
`char`, `string`, `void`, `Self`, `Mutex`, `Channel`, `Task`, `Option`,
`Result` and `Iterator`; any other name with arguments is a declared generic
scheme. `fn(int) -> int` is a first-class function type with no parameter
names. The fixed-width C spellings `i64`, `f64`, `u8`, `i32` and `usize` are
licensed only on a `repr(C)` declaration; outside one, an integer field is
Yashy's `int` ([E0106](../errors/E0106.md)).

Corpus: [types.rs](../../crates/yashy-parser/src/types.rs),
[layout.md](layout.md).