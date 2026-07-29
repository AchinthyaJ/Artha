use std::fs;
use std::collections::HashMap;

#[derive(Debug)]
enum Token {
    Identifier(String),
    Dot,
    LeftParen,
    RightParen,
    String(String),
    Equals,
}

#[derive(Debug)]
enum Expression {
    String(String),
    Variable(String),
}

#[derive(Debug)]
struct FunctionCall {
    namespace: String,
    function: String,
    argument: Expression,
}

#[derive(Debug)]
struct VariableAssignment {
    variable: String,
    value: String,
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
fn main() {
    let source = fs::read_to_string("main.arth")
        .expect("Could not read main.arth");
    let mut identifier = String::new();
    let mut string = String::new();
    let mut tokens = Vec::new();
    let mut in_string = false;
    for ch in source.chars() {
        if in_string {
            if ch == '"' {
                tokens.push(Token::String(string.clone()));
                string.clear();
                in_string = false;
            } else {
                string.push(ch);
            }
            continue;
        }
        if ch.is_alphabetic() {
            identifier.push(ch);
        } else {
            if !identifier.is_empty() {
                tokens.push(Token::Identifier(identifier.clone()));
                identifier.clear();
            }
            match ch {
                '.' => tokens.push(Token::Dot),
                '(' => tokens.push(Token::LeftParen),
                ')' => tokens.push(Token::RightParen),
                '"' => {
                    in_string = true;
                },
                '=' => tokens.push(Token::Equals),
                _ => {}
            }
        }
    }
     if !identifier.is_empty() {
        tokens.push(Token::Identifier(identifier));
    }
    println!("========== OUTPUT ==========");
    let ast = parse(&tokens);
    interpret(ast);
}

fn parse(tokens: &Vec<Token>) -> Program {
    let mut statements = Vec::new();
    let mut current = 0;
    while current < tokens.len() {
        match &tokens[current + 1] {
            Token::Dot => {
                let namespace = match &tokens[current] {
                   Token::Identifier(name) => name.clone(),
                    _ => panic!("Expected namespace"),
                };
                let function = match &tokens[current + 2] {
                    Token::Identifier(name) => name.clone(),
                    _ => panic!("Expected function"),
                };
               let argument = match &tokens[current + 4] {
                 Token::String(text) => Expression::String(text.clone()),
                 Token::Identifier(name) => Expression::Variable(name.clone()),
                 _ => panic!("Expected string or variable"),
                };
                statements.push(
                    Statement::FunctionCall(FunctionCall {
                        namespace,
                        function,
                        argument,
                    })
                );
                current += 6;
            }
            Token::Equals => {
                let variable = match &tokens[current] {
                    Token::Identifier(name) => name.clone(),
                    _ => panic!("Expected variable"),
                };
                let value = match &tokens[current + 2] {
                    Token::String(text) => text.clone(),
                    _ => panic!("Expected string"),
                };
                statements.push(
                    Statement::VariableAssignment(
                        VariableAssignment {
                            variable,
                            value,
                        }
                    )
                );
                current += 3;
            }
            _ => panic!("Unknown statement"),
        }
    }
    Program {
        statements,
    }
}
fn interpret(program: Program) {
    let mut variables:HashMap<String, String> = HashMap::new();
    for statement in program.statements {
        match statement {
            Statement::FunctionCall(call) => {
                if call.namespace == "arth"
                    && call.function == "torsu" {
                    match call.argument {
                        Expression::String(text) => {
                            println!("{}", text);
                        }
                        Expression::Variable(name) => {
                            match variables.get(&name) {
                                Some(value) => {
                                    println!("{}", value);
                                }
                                None => {
                                    panic!("Arth couldn't find the variable: {}", name)
                                }
                            }
                        }
                    }
                } else {
                    panic!("Unknown function: {}.{}", call.namespace, call.function);
                }
            }

            Statement::VariableAssignment(var) => {
                variables.insert(var.variable, var.value,);
            }
        }
    }
}