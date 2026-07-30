use crate::lexer::Token;

/// An expression that can appear as an argument or on the right-hand side of `=`.
/// `Call` allows nesting like `a.i()` or `a.r(1, 10)` inside other calls.
#[derive(Clone, Debug)]
pub enum Expression {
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
pub struct FunctionCall {
    pub namespace: String,
    pub function: String,
    pub arguments: Vec<Expression>,
}

#[derive(Debug)]
pub struct VariableAssignment {
    pub variable: String,
    pub value: Expression,
}

#[derive(Debug)]
pub enum Statement {
    FunctionCall(FunctionCall),
    VariableAssignment(VariableAssignment),
    IfStatement {
        condition: Expression,
        body: Vec<Statement>,
    },
    ElseStatement {
        body: Vec<Statement>,
    },
    ElifStatement {
        condition: Expression,
        body: Vec<Statement>,
    },
}

#[derive(Debug)]
pub struct Program {
    pub statements: Vec<Statement>,
}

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

pub fn parse(tokens: &[Token]) -> Program {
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
