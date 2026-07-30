mod lexer;
mod parser;
mod interpret;

use std::fs;
use lexer::lex;
use parser::parse;
use interpret::interpret;

fn main() {
    let source = fs::read_to_string("main.arth")
        .expect("Could not read main.arth");
    let tokens = lex(&source);
    let ast = parse(&tokens);
    interpret(ast);
}
