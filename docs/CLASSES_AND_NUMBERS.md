# Classes and small numbers

Both work the same in the native and the C backend.

## Classes

```agi
class Account:
    owner: string
    balance: i64 = 0

    fn deposit(amount: i64) -> bool:
        if amount <= 0:
            return false
        self.balance += amount
        return true

    fn label() -> string:
        return "Account of " + self.owner

class Savings extends Account:
    rate: i64 = 5

    fn deposit(amount: i64) -> bool:
        return super.deposit(amount + amount * self.rate / 100)

fn main() -> void:
    let a = Savings("Ann")
    a.deposit(200)
    print(a.label())
    print(a.balance)
```

- A class needs at least one field written `name: type`, its own or inherited.
  Other classes are framework classes, such as controllers.
- `Savings(...)` takes the fields that have no default, in order, inherited
  fields first. If the class has an `init` method, it takes the parameters of
  `init`; fields without a default then start empty.
- `self` is available in every method. Writing it as the first parameter is
  optional.
- Methods change the object they are called on. Assigning an object or passing
  it to a function copies it, like a struct; a list inside the copy still
  shares its elements.
- A method called through `self` is the one of the object's own class, so an
  inherited method uses overridden methods.

Limits:

- A class and the class it extends must be in the same file. Other files can
  import and use both.
- A `Savings` cannot be passed where an `Account` is expected.
- There are no private members, static members or interfaces.
- Text and lists that a method stores in its object are released when the
  function that called it returns. A loop that replaces the text of an object
  many times keeps the old texts until then; put such work in a function.

## Small numbers

| Type | Lowest | Highest |
| --- | --- | --- |
| `i8` | -128 | 127 |
| `u8` | 0 | 255 |
| `i16` | -32768 | 32767 |
| `u16` | 0 | 65535 |

Results wrap: `250 + 10` as `u8` is 4. A constant that does not fit is a compile
error. Both sides of an operator need the same type; to mix types, first store
the value in a variable of the other type: `let wide: i64 = small`.

In structs, objects and memory behind a `ptr` each number takes only its own
size. Lists still store every number as a 64-bit decimal.
