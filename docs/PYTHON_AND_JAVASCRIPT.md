# Python and JavaScript in AGILANG

What programs in these languages use every day, and how to write it in
AGILANG. It is all compiled to machine code, needs no import unless noted, and
works the same with the C backend. The parts of it that a program does not use
are not compiled into it.

```agi
class Dog:
    name: string
    age: i64 = 1

    fn to_text() -> string:
        return f"{self.name} ({self.age})"

async fn feed(dog: Dog) -> string:
    async_sleep(10)
    return dog.name + " is full"

fn main() -> void:
    let dogs = [Dog("Rex"), Dog("Fido")]
    let ages: Map<string, i64> = {}
    for dog in dogs:
        ages[dog.name] = dog.age
    print(dogs)
    print(ages)
    print(dogs.map(fn(d) => d.name.upper()).join(", "))
    print(wait_all(dogs.map(fn(d) => feed(d))))
    try:
        print(ages["Tom"])
    catch e:
        print(e.message)
```

## Lists, maps and sets

| Python | JavaScript | AGILANG |
| --- | --- | --- |
| `["a", "b"]` | the same | the same, a `List<string>` |
| `[]` | `[]` | `List<string>()` |
| `{"a": 1}` | `new Map(...)` | `let m: Map<string, i64> = {"a": 1}` |
| `xs.append(x)` | `xs.push(x)` | either |
| `len(xs)` | `xs.length` | `xs.size()` |
| `xs[-1]`, `xs[1:3]` | `xs.at(-1)`, `xs.slice(1, 3)` | `xs[-1]`, `xs[1:3]` |
| `x in xs`, `k not in m` | `includes`, `has` | `x in xs`, `k not in m` |
| `m.get(k, 0)` | `m.get(k) ?? 0` | `m.get(k, 0)` |
| `for x in xs` | `for (const x of xs)` | `for x in xs` |
| `for i, x in enumerate(xs)` | `xs.entries()` | `for i, x in xs` |
| `for k, v in m.items()` | `for (const [k, v] of m)` | `for k, v in m` |
| `range(1, 10, 2)` | | `for i in range(1, 10, 2)` |
| `[f(x) for x in xs if x > 0]` | `xs.filter(...).map(f)` | either |
| `zip(a, b)` | | `zip(a, b)` |
| `sorted(xs)` | `xs.toSorted()` | `xs.sorted()`, `xs.sort_by(fn(a, b) => ...)` |

Lists also have `pop`, `insert`, `remove`, `remove_at`, `index_of`, `count_of`,
`first`, `last`, `clear`, `copy`, `extend`, `reverse`, `filter`, `reduce`, `each`,
`any`, `all`, `find`, `sum`, `smallest`, `largest` and `join`; maps have `keys`,
`values`, `remove`, `update`, `copy` and `clear`; sets have `add`, `add_all`, `has`,
`remove`, `union`, `common`, `without` and `to_list`.

- Maps and sets keep the order in which entries were added. Keys are text,
  numbers or `bool`.
- A copy of a list or map shares its elements, as in both languages. `copy()`
  makes a separate one. Objects of your own classes are still copied whole.
- `==` compares the elements.
- A list of plain numbers without a type, `[1, 2, 3]`, stays the numeric `array`
  that tensors and `sum` use. Write `let xs: List<i64> = [1, 2, 3]` for a `List`.

## Short forms

| Write | Meaning |
| --- | --- |
| `a if ready else b` | one of two values; only that one is computed |
| `1 < x < 5`, `not a == b` | as in Python |
| `7 // 2`, `2 ** 10` | division that rounds down, and powers, for `i64` and `f64` |
| `x %= 3`, `x \|= 1`, `x <<= 2` | every operator has its `=` form |
| `"""..."""` | text of several lines |
| `f"{xs.join(", ")}"` | the braces can hold text of their own |
| `assert x > 0, "message"` | throws an error of the kind `assert` |
| `pass` | does nothing |

Between `(` and `)` a call can go over several lines.

## Tuples

`(1, "a")` is a value of the type `(i64, string)`, with 2 to 6 parts.
`return low, high` gives several results, `let low, high = f()` takes them, and
`a, b = b, a` swaps. `pair.0` is the first part.

## Arguments

```agi
fn greet(name: string, greeting: string = "Hello", ...others: string) -> string:
    ...

greet("Ann")
greet("Ann", greeting="Hi")
greet("Ann", "Hi", "Bo", "Cy")
greet("Ann", "Hi", ...names)
```

A default value can be any expression; it is computed for each call, so
`tags: List<string> = List<string>()` is a new list each time. Arguments are
computed in the order of the parameters. Functions inside functions and `fn(...)`
values take all their arguments in order. Fields of a class that have a default
can be given too: `Dog("Rex", age=3)`.

## Values that may be missing

`string?` is text or `null`. A `string` fits where a `string?` is wanted, but not
the other way: `x.value()` takes the value out and throws if there is none, and
`x.or_else("none")` gives another one instead. Test with `x == null` or `match`.

## Enums with values, and match

```agi
enum Shape:
    Circle(radius: f64)
    Box(f64, f64)
    Empty

    fn area() -> f64:
        match self:
            Shape.Circle(r):
                return 3.14159 * r * r
            Shape.Box(w, h):
                return w * h
            Shape.Empty:
                return 0.0
```

`match` also takes numbers, text and `bool`, several patterns with `|`, a
condition after `if`, and `_` for the rest:

```agi
match code:
    200 | 201:
        print("good")
    404 if quiet:
        pass
    _:
        print("bad")
```

It is an error to forget a variant. Enums can have type parameters
(`enum Tree<T>`) and hold themselves.

## Interfaces

```agi
interface Shape:
    fn area() -> f64

class Square implements Shape:
    side: f64
    fn area() -> f64:
        return self.side * self.side

let shapes: List<Shape> = [Square(2.0), Circle(1.0)]
```

Any object with the methods fits, with or without `implements`, which only lets
the compiler check it at the class. The interface value holds a copy of the
object, and copies of the interface value share it. This is also the way to keep
objects of several classes in one list: an object of a class is not accepted
where the class it extends is wanted.

`static fn` belongs to the class: `Clock.now()`. A class can extend a generic one:
`class Names extends Stack<string>`.

## Generators

```agi
fn count(n: i64) -> Generator<i64>:
    let i = 0
    while i < n:
        yield i
        i += 1

for x in count(1000000):
    if x > 5:
        break
```

`next()` gives a `T?`, `take(n)` the next `n` values and `to_list()` all. A generator
nobody finishes ends with the function that uses it; its `finally` lines do not run
then. `await` cannot stand between its `yield`s. In the C backend each generator
is a thread of the system, so many of them at once are slower there.

## Text

`f"{name} is {age + 1}"`, and `size` (bytes), `length` (characters), `split`,
`words`, `lines`, `chars`, `slice`, `at`, `find`, `contains`, `starts_with`,
`ends_with`, `count_of`, `replace`, `trim`, `upper`, `lower`, `repeat`,
`pad_start`, `pad_end`, `to_int` and `to_float`. Positions count characters.
`upper` and `lower` change only the letters A to Z. `TextBuilder` joins many
pieces quickly.

## Functions as values

`fn(x: i64) => x * 2` is a function without a name. Where the type is known, as
in `xs.map(fn(x) => x * 2)`, the types can be left out. A longer function is
written inside another with `fn name(...):`. Both use the variables around them,
and changes are seen on both sides. Inside a method they work on a copy of
`self`; its lists and maps are shared.

## Generic code

```text
class Box<T>:              struct Pair<A, B>:        fn largest<T>(a: T, b: T) -> T:
    value: T                   first: A                  if a > b: ...
```

`Box(5)` and `largest("a", "b")` find the types by themselves; `Box<i64>(5)`
gives them. Every type gets machine code of its own, so generic code is as fast
as code written for one type.

A class takes part in the language through its methods: `to_text` for `print`,
`equals` for `==`, `plus` for `+`, `place` for `x[i]`, `put` for `x[i] = v`,
`next_index` and `item_at` for `for`.

## Errors

`throw "text"`, `throw Error("kind", "text")` or any object with a `message`.
`catch e:` gives `e.message` and `e.kind`, which is `error`, the name of the class,
or `runtime` for failures such as a division by zero. `finally` always runs, also
after `return`. An error that nobody catches ends the program with status 2.

## async and await

`async fn` starts a task and returns a `Future`. `await` lets other tasks run
until the result is there, or throws the error of the task. Tasks take turns on
one thread, so they can share lists and maps without locks. A task begins when
something waits for the first time. `async_sleep(ms)` pauses one task,
`wait_all(futures)` waits for a list of them. `main` itself is not `async`, but can
use `await`; tasks nobody waited for end with it.

Reading files and network connections still stops all tasks until it is done;
`task_spawn` runs work on other processor cores.

## JSON and web

`json_parse(text)` gives a `Json`: `j["users"][0]["name"].as_text()`, `as_int`,
`as_float`, `as_bool`, `is_null`, `has`, `size`, `items`, `fields`. Build one with
`json_object()`, `json_array()`, `json_text`, `json_int`, `json_number` and
`json_bool`. `to_text()` writes it. Numbers are 64-bit decimals, as in JavaScript.

`import std.http` adds `http_serve`, `http_get` and `http_post`; see
`examples/native/http_probe.agi`. It speaks plain HTTP to addresses such as
`127.0.0.1` or `localhost`. `https` and names such as `example.com` need the
builtin `http.get`, which uses the C backend.

## Ready-made modules

| Import | Gives |
| --- | --- |
| `std.regex` | `Regex(pattern, ignore_case=true)` with `matches`, `find`, `find_all`, `replace`, `replace_with` and `split`. No pattern can make it hang. Without references to groups and looking ahead; `\w`, `\d` and `\s` know ASCII only |
| `std.dates` | `DateTime.now()`, `.of(2026, 12, 30)`, `.parse("2026-12-30T21:05:00Z")`, `add(days=1)`, `add_months`, `format("%d %B %Y")`, `days_since`, in UTC |
| `std.files` | `read_text`, `read_lines`, `write_text`, `append_text` |
| `std.csv` | `csv_read`, `csv_write` |
| `std.random` | `random()` or `Random(seed)` with `int(1, 6)`, `float()`, `choice` and `shuffle`. Not for secrets |
| `std.hash` | `sha256`, `hmac_sha256`, `md5`, `crc32`, `base64_encode`, `base64_decode`, `hex_of`, `from_hex`, `url_encode`, `url_decode` |

## Memory

There is no garbage collector to wait for. What a function creates is released
when it returns, unless it returned it, put it into something that came from
outside, or started a task; then its caller releases it. A program that puts
values into one long-lived map or list for days keeps the replaced ones until
the function that made the map returns.

## Not there yet

Named arguments for functions held in variables, comprehensions for maps, `with`,
passing an object where its base class is wanted, https and name lookup without
C, local time zones, and a way to install packages of others.
