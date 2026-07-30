use std::collections::HashMap;
use std::io::{self, Write};
use std::thread;
use std::time::Duration;
use rand::Rng;

use crate::parser::{Program, Statement, Expression};

#[derive(Clone, Debug)]
pub enum Value {
    String(String),
    Number(i64),
}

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

pub fn interpret(program: Program) {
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
            _ => {}
        }
    }
}
