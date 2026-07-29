use std::fs;

#[derive(Debug)]
enum Token {
    Identifier(String),
    Dot,
    LeftParen,
    RightParen,
    String(String),
}

#[derive(Debug)]
struct FunctionCall {
    namespace: String,
    function: String,
    argument: String,
}

#[derive(Debug)]
struct Program {
    statements: Vec<FunctionCall>,
}

fn main() {
    let source = fs::read_to_string("main.torsu")
        .expect("Could not read main.torsu");

    let mut identifier = String::new();
    let mut string = String::new();
    let mut tokens = Vec::new();
    let mut in_string = false;

    for ch in source.chars() {

        // If we're inside a string...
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

        // Normal identifier collection
        if ch.is_alphabetic() {
            identifier.push(ch);
        } else {

            // Finish current identifier
            if !identifier.is_empty() {
                tokens.push(Token::Identifier(identifier.clone()));
                identifier.clear();
            }

            // Decide what symbol this is
            match ch {

                '.' => tokens.push(Token::Dot),

                '(' => tokens.push(Token::LeftParen),

                ')' => tokens.push(Token::RightParen),

                '"' => {
                    in_string = true;
                }

                _ => {}
            }
        }
    }

    // Last identifier
    if !identifier.is_empty() {
        tokens.push(Token::Identifier(identifier));
    }

    println!("========== TOKENS ==========");

    let ast = parse(&tokens);

    println!("{:#?}", ast);

    interpret(ast);
}

fn parse(tokens: &Vec<Token>) -> Program {
    let mut statements = Vec::new();

    let mut current = 0;

    while current + 5 < tokens.len() {

        let namespace = match &tokens[current] {
            Token::Identifier(name) => name.clone(),
            _ => panic!("Expected namespace"),
        };

        let function = match &tokens[current + 2] {
            Token::Identifier(name) => name.clone(),
            _ => panic!("Expected function"),
        };

        let argument = match &tokens[current + 4] {
            Token::String(text) => text.clone(),
            _ => panic!("Expected string"),
        };

        statements.push(FunctionCall {
            namespace,
            function,
            argument,
        });

        current += 6;
    }

    Program { statements }
}

fn interpret(program: Program) {

    for call in program.statements {

        if call.namespace == "torsu"
            && call.function == "torsu" {

            println!("{}", call.argument);

        }

    }

}