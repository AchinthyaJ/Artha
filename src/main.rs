use std::fs;
use std::collections::HashMap;
use std::io::{self, Write};
use std::thread;
use std::time::Duration;
use rand::Rng;

#[derive(Debug)]
enum Token {
    Identifier(String),
    Dot,
    LeftParen,
    RightParen,
    String(String),
    Equals,
    Number(i64),
    Comma,
}

#[derive(Clone, Debug)]
enum Value {
    String(String),
    Number(i64),
}

/// An expression that can appear as an argument or on the right-hand side of `=`.
/// `Call` allows nesting like `a.i()` or `a.r(1, 10)` inside other calls.
#[derive(Clone, Debug)]
enum Expression {
    String(String),
    Number(i64),
    Variable(String),
    Call {
        namespace: String,
        function: String,
        arguments: Vec<Expression>,
    },
}

#[derive(Debug)]
struct FunctionCall {
    namespace: String,
    function: String,
    arguments: Vec<Expression>,
}

#[derive(Debug)]
struct VariableAssignment {
    variable: String,
    value: Expression,
}

#[derive(Debug)]
enum Statement {
    FunctionCall(FunctionCall),
    VariableAssignment(VariableAssignment),
}

#[derive(Debug)]
struct Program {
    statements: Vec<Statement>,
}

// ─── Lexer ───────────────────────────────────────────────────────────────────

fn lex(source: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut identifier = String::new();
    let mut string = String::new();
    let mut in_string = false;
    let chars: Vec<char> = source.chars().collect();
    let mut current = 0;

    while current < chars.len() {
        let ch = chars[current];

        if in_string {
            if ch == '"' {
                tokens.push(Token::String(string.clone()));
                string.clear();
                in_string = false;
            } else {
                string.push(ch);
            }
            current += 1;
            continue;
        }

        // Identifiers: letters and underscores
        if ch.is_alphabetic() || ch == '_' {
            identifier.push(ch);
            current += 1;
            continue;
        }

        // Numbers
        if ch.is_ascii_digit() {
            if !identifier.is_empty() {
                tokens.push(Token::Identifier(identifier.clone()));
                identifier.clear();
            }
            let mut number = String::new();
            while current < chars.len() && chars[current].is_ascii_digit() {
                number.push(chars[current]);
                current += 1;
            }
            tokens.push(Token::Number(number.parse::<i64>().unwrap()));
            continue;
        }

        // Flush any pending identifier
        if !identifier.is_empty() {
            tokens.push(Token::Identifier(identifier.clone()));
            identifier.clear();
        }

        // Comments: /// skips the rest of the line
        if ch == '/'
            && current + 2 < chars.len()
            && chars[current + 1] == '/'
            && chars[current + 2] == '/'
        {
            while current < chars.len() && chars[current] != '\n' {
                current += 1;
            }
            continue;
        }

        match ch {
            '.' => tokens.push(Token::Dot),
            '(' => tokens.push(Token::LeftParen),
            ')' => tokens.push(Token::RightParen),
            '"' => in_string = true,
            '=' => tokens.push(Token::Equals),
            ',' => tokens.push(Token::Comma),
            _ => {} // whitespace / newlines silently skipped
        }
        current += 1;
    }

    if !identifier.is_empty() {
        tokens.push(Token::Identifier(identifier));
    }

    tokens
}

// ─── Parser ──────────────────────────────────────────────────────────────────

/// Parse a single expression starting at `tokens[*i]`, advancing `*i` past it.
fn parse_expression(tokens: &[Token], i: &mut usize) -> Expression {
    match &tokens[*i] {
        Token::String(s) => {
            let s = s.clone();
            *i += 1;
            Expression::String(s)
        }
        Token::Number(n) => {
            let n = *n;
            *i += 1;
            Expression::Number(n)
        }
        Token::Identifier(name) => {
            // Peek ahead: is this a nested function call (namespace.func(...))?
            if *i + 1 < tokens.len() && matches!(tokens[*i + 1], Token::Dot) {
                let namespace = name.clone();
                *i += 2; // skip identifier and dot

                let function = match &tokens[*i] {
                    Token::Identifier(f) => {
                        let f = f.clone();
                        *i += 1;
                        f
                    }
                    other => panic!("Expected function name after '.', got {:?}", other),
                };

                if !matches!(tokens[*i], Token::LeftParen) {
                    panic!("Expected '(' after {}.{}", namespace, function);
                }
                *i += 1; // skip '('

                let arguments = parse_arguments(tokens, i);

                if !matches!(tokens[*i], Token::RightParen) {
                    panic!("Expected ')' to close {}.{}(...)", namespace, function);
                }
                *i += 1; // skip ')'

                Expression::Call { namespace, function, arguments }
            } else {
                // Plain variable reference
                let name = name.clone();
                *i += 1;
                Expression::Variable(name)
            }
        }
        other => panic!("Expected expression, got {:?}", other),
    }
}

/// Parse a comma-separated list of expressions until a `)` is reached.
fn parse_arguments(tokens: &[Token], i: &mut usize) -> Vec<Expression> {
    let mut arguments = Vec::new();
    while *i < tokens.len() && !matches!(tokens[*i], Token::RightParen) {
        arguments.push(parse_expression(tokens, i));
        if *i < tokens.len() && matches!(tokens[*i], Token::Comma) {
            *i += 1; // skip comma
        }
    }
    arguments
}

fn parse(tokens: &[Token]) -> Program {
    let mut statements = Vec::new();
    let mut current = 0;

    while current < tokens.len() {
        if current + 1 >= tokens.len() {
            break;
        }
        match &tokens[current + 1] {
            Token::Dot => {
                // Statement-level function call: namespace.function(args)
                let namespace = match &tokens[current] {
                    Token::Identifier(name) => name.clone(),
                    _ => panic!("Expected namespace identifier"),
                };
                let function = match &tokens[current + 2] {
                    Token::Identifier(name) => name.clone(),
                    _ => panic!("Expected function name after '.'"),
                };
                if !matches!(tokens[current + 3], Token::LeftParen) {
                    panic!("Expected '(' after {}.{}", namespace, function);
                }
                let mut i = current + 4;
                let arguments = parse_arguments(tokens, &mut i);
                if !matches!(tokens[i], Token::RightParen) {
                    panic!("Expected ')' to close {}.{}(...)", namespace, function);
                }
                i += 1; // skip ')'
                statements.push(Statement::FunctionCall(FunctionCall { namespace, function, arguments }));
                current = i;
            }
            Token::Equals => {
                // Variable assignment: name = <expression>
                let variable = match &tokens[current] {
                    Token::Identifier(name) => name.clone(),
                    _ => panic!("Expected variable name"),
                };
                let mut i = current + 2;
                let value = parse_expression(tokens, &mut i);
                statements.push(Statement::VariableAssignment(VariableAssignment { variable, value }));
                current = i;
            }
            other => panic!("Unknown statement — unexpected token {:?}", other),
        }
    }

    Program { statements }
}

// ─── Interpreter ─────────────────────────────────────────────────────────────

/// Evaluate a single expression, returning its runtime Value.
fn eval_expression(expr: Expression, variables: &HashMap<String, Value>) -> Value {
    match expr {
        Expression::String(s) => Value::String(s),
        Expression::Number(n) => Value::Number(n),
        Expression::Variable(name) => variables
            .get(&name)
            .unwrap_or_else(|| panic!("Undefined variable: {}", name))
            .clone(),
        Expression::Call { namespace, function, arguments } => {
            eval_call(&namespace, &function, arguments, variables)
        }
    }
}

/// Execute (or evaluate) a built-in function call, returning its Value.
///
/// - `a.t(...)` / `a.torsu(...)` — print each arg, returns empty string
/// - `a.i(...)` / `a.input(...)` — optionally print prompt, read a line of stdin, return it
/// - `a.r(...)` / `a.random(...)` — return a random number in [min, max]
fn eval_call(
    namespace: &str,
    function: &str,
    arguments: Vec<Expression>,
    variables: &HashMap<String, Value>,
) -> Value {
    // ── sleep namespace ───────────────────────────────────────────────────
    if namespace == "s" || namespace == "sleep" {
        let amount = arguments.into_iter().next()
            .map(|arg| match eval_expression(arg, variables) {
                Value::Number(n) => n,
                Value::String(s) => s.parse::<i64>().unwrap_or(0),
            })
            .unwrap_or(0);

        match function {
            "sec" | "seconds" => thread::sleep(Duration::from_secs(amount as u64)),
            "ms"  | "millis"  => thread::sleep(Duration::from_millis(amount as u64)),
            other => panic!("Unknown sleep function: s.{}", other),
        }
        return Value::String(String::new());
    }

    if namespace != "arth" && namespace != "a" {
        panic!("Unknown namespace: {}", namespace);
    }

    match function {
        // ── print ──────────────────────────────────────────────────────────
        "torsu" | "t" => {
            for arg in arguments {
                let value = eval_expression(arg, variables);
                match value {
                    Value::String(text) => println!("{}", text),
                    Value::Number(num) => println!("{}", num),
                }
            }
            Value::String(String::new())
        }

        // ── input ──────────────────────────────────────────────────────────
        "input" | "i" => {
            // If a prompt argument is given, print it inline (no newline)
            if !arguments.is_empty() {
                let prompt = eval_expression(arguments.into_iter().next().unwrap(), variables);
                match prompt {
                    Value::String(s) => print!("{} ", s),
                    Value::Number(n) => print!("{} ", n),
                }
                io::stdout().flush().expect("Failed to flush stdout");
            }
            let mut line = String::new();
            io::stdin().read_line(&mut line).expect("Failed to read input");
            Value::String(line.trim().to_string())
        }

        // ── random ─────────────────────────────────────────────────────────
        // Evaluate args first so nested calls like a.r(a.i("Min:"), 10) work
        "random" | "r" => {
            let values: Vec<Value> = arguments
                .into_iter()
                .map(|arg| eval_expression(arg, variables))
                .collect();

            let to_i64 = |v: &Value, default: i64| match v {
                Value::Number(n) => *n,
                Value::String(s) => s.parse::<i64>().unwrap_or(default),
            };

            let min = values.first().map(|v| to_i64(v, 1)).unwrap_or(1);
            let max = values.get(1).map(|v| to_i64(v, 100)).unwrap_or(100);

            let mut rng = rand::rng();
            Value::Number(rng.random_range(min..=max))
        }

        other => panic!("Unknown function: {}.{}", namespace, other),
    }
}

fn interpret(program: Program) {
    let mut variables: HashMap<String, Value> = HashMap::new();
    for statement in program.statements {
        match statement {
            Statement::VariableAssignment(var) => {
                let value = eval_expression(var.value, &variables);
                variables.insert(var.variable, value);
            }
            Statement::FunctionCall(call) => {
                eval_call(&call.namespace, &call.function, call.arguments, &variables);
            }
        }
    }
}

// ─── Entry point ─────────────────────────────────────────────────────────────

fn main() {
    let source = fs::read_to_string("main.arth")
        .expect("Could not read main.arth");
    let tokens = lex(&source);
    let ast = parse(&tokens);
    interpret(ast);
}
