# Artha Syntax Guide

Artha features a clean and easy-to-learn syntax, tailored for interactive terminal apps and general scripting.

## Variables and Data Types
Variables are dynamically typed and can be assigned without any keywords.
```artha
x = 10
name = "Artha"
is_active = 1 // Use 1 for true, 0 for false
```

## Built-in Output and Input
Artha has a concise standard namespace (`a`) for common terminal operations.
- `a.t()` is used to print to the terminal, and supports template formatting with `{}`.
- `a.i()` is used to prompt the user for input.

```artha
name = a.i("What is your name?")
a.t("Welcome to the game, {}!", name)
```

## Control Flow

### If / Elif / Else
```artha
hp = 50
if (hp > 80) {
    a.t("You are healthy.")
} elif (hp > 20) {
    a.t("You are wounded.")
} else {
    a.t("You are in critical condition!")
}
```

### While Loops
```artha
running = 1
while (running == 1) {
    choice = a.i("Enter 0 to quit:")
    if (choice == "0") {
        running = 0
        break
    }
}
```

## Functions
Define a function using the `fn.` prefix. Return values are yielded using the `ans` keyword.
```artha
fn.calculate_damage(base, weapon) {
    total = base + weapon
    ans total
}

damage = calculate_damage(10, 5)
```

## Classes and Objects
Artha supports Object-Oriented programming. Use the `class.` prefix to define classes, and `fn.init` for constructors. Instance variables are accessed via `self.`.

```artha
class.Hero {
    fn.init(name) {
        self.name = name
        self.hp = 100
    }

    fn.take_damage(amount) {
        self.hp = self.hp - amount
        a.t("{} took {} damage. HP is now {}", self.name, amount, self.hp)
    }
}

// Instantiate an object
my_hero = Hero("Arthur")
my_hero.take_damage(15)
```

## Modules and Imports
You can split your Artha code into multiple files and import them natively.

```artha
import "hero.artha"
import "dungeon.artha"
```

## Lists (Arrays)
Artha has a built-in `list` namespace to manage arrays.

```artha
my_list = list.new()
list.append(my_list, "Sword")
list.append(my_list, "Shield")

size = list.len(my_list)
item = list.get(my_list, 0)
```

## Colors and Text Formatting
Artha supports a built-in `color` namespace for ANSI formatting. You can either pass a string argument to color functions to wrap the text, or call them without arguments to get the raw ANSI code.

```artha
import namespace color

// 1. Wrapping text
a.t(color.red("This is red text!"))
a.t(color.green("This is green text!"))

// 2. Raw ANSI code formatting
a.t("{}Bold Green Text{}", color.bold() + color.green(), color.reset())
```
Supported functions under `color`:
- `red`, `green`, `yellow`, `blue`, `magenta`, `cyan`, `white`, `black`
- `bold`
- `reset`

## Terminal Utilities
Use `a.clear()` or `a.c()` to clear the terminal screen and move the cursor to the top-left corner.
```artha
a.t("Press Enter to clear screen...")
a.i()
a.clear() // Clears the output
a.t("Fresh start!")
```

