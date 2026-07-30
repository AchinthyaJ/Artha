use crate::lexer::{Token, SpannedToken};

#[derive(Clone, Debug)]
pub enum Expression {
    String(String, usize, usize),
    Number(i64, usize, usize),
    Variable(String, usize, usize),
    List(Vec<Expression>, usize, usize),
    IndexAccess {
        list: Box<Expression>,
        index: Box<Expression>,
        line: usize,
        col: usize,
    },
    Call {
        namespace: String,
        function: String,
        arguments: Vec<Expression>,
        line: usize,
        col: usize,
    },
    Binary {
        left: Box<Expression>,
        operator: Operator,
        right: Box<Expression>,
        line: usize,
        col: usize,
    },
    FieldAccess {
        object: Box<Expression>,
        field: String,
        line: usize,
        col: usize,
    },
    ObjectInstantiation {
        class_name: String,
        arguments: Vec<Expression>,
        line: usize,
        col: usize,
    },
    MethodCall {
        object: Box<Expression>,
        method: String,
        arguments: Vec<Expression>,
        line: usize,
        col: usize,
    },
}

impl Expression {
    pub fn line(&self) -> usize {
        match self {
            Expression::String(_, l, _) => *l,
            Expression::Number(_, l, _) => *l,
            Expression::Variable(_, l, _) => *l,
            Expression::List(_, l, _) => *l,
            Expression::IndexAccess { line, .. } => *line,
            Expression::Call { line, .. } => *line,
            Expression::Binary { line, .. } => *line,
            Expression::FieldAccess { line, .. } => *line,
            Expression::ObjectInstantiation { line, .. } => *line,
            Expression::MethodCall { line, .. } => *line,
        }
    }

    pub fn col(&self) -> usize {
        match self {
            Expression::String(_, _, c) => *c,
            Expression::Number(_, _, c) => *c,
            Expression::Variable(_, _, c) => *c,
            Expression::List(_, _, c) => *c,
            Expression::IndexAccess { col, .. } => *col,
            Expression::Call { col, .. } => *col,
            Expression::Binary { col, .. } => *col,
            Expression::FieldAccess { col, .. } => *col,
            Expression::ObjectInstantiation { col, .. } => *col,
            Expression::MethodCall { col, .. } => *col,
        }
    }
}

#[derive(Clone, Debug)]
pub enum Operator {
    Add,
    Subtract,
    Multiply,
    Divide,

    Equal,
    NotEqual,

    Greater,
    GreaterEqual,

    Less,
    LessEqual,
}

#[derive(Clone, Debug)]
pub struct FunctionCall {
    pub namespace: String,
    pub function: String,
    pub arguments: Vec<Expression>,
    pub line: usize,
    pub col: usize,
}

#[derive(Clone, Debug)]
pub struct VariableAssignment {
    pub variable: String,
    pub value: Expression,
    pub line: usize,
    pub col: usize,
}

#[derive(Clone, Debug)]
pub struct MethodDefinition {
    pub name: String,
    pub parameters: Vec<String>,
    pub body: Vec<Statement>,
    pub line: usize,
    pub col: usize,
}

#[derive(Clone, Debug)]
pub enum Statement {
    FunctionCall(FunctionCall),
    VariableAssignment(VariableAssignment),
    If {
        condition: Expression,
        body: Vec<Statement>,
        line: usize,
        col: usize,
    },
    Else {
        body: Vec<Statement>,
        line: usize,
        col: usize,
    },
    Elif {
        condition: Expression,
        body: Vec<Statement>,
        line: usize,
        col: usize,
    },
    While {
        condition: Expression,
        body: Vec<Statement>,
        line: usize,
        col: usize,
    },
    For {
        init: Box<Statement>,
        condition: Expression,
        step: Box<Statement>,
        body: Vec<Statement>,
        line: usize,
        col: usize,
    },
    ForEach {
        variable: String,
        iterable: Expression,
        body: Vec<Statement>,
        line: usize,
        col: usize,
    },
    Break {
        line: usize,
        col: usize,
    },
    Continue {
        line: usize,
        col: usize,
    },
    Return(Expression, usize, usize),
    FunctionDefinition {
        name: String,
        parameters: Vec<String>,
        body: Vec<Statement>,
        line: usize,
        col: usize,
    },
    Import {
        imports: Vec<ImportItem>,
        is_namespace: bool,
        line: usize,
        col: usize,
    },
    ClassDeclaration {
        name: String,
        methods: std::collections::HashMap<String, MethodDefinition>,
        line: usize,
        col: usize,
    },
    PropertyAssignment {
        object: String,
        property: String,
        value: Expression,
        line: usize,
        col: usize,
    },
    IndexAssignment {
        list: Expression,
        index: Expression,
        value: Expression,
        line: usize,
        col: usize,
    },
}

impl Statement {
    pub fn line(&self) -> usize {
        match self {
            Statement::FunctionCall(c) => c.line,
            Statement::VariableAssignment(v) => v.line,
            Statement::If { line, .. } => *line,
            Statement::Else { line, .. } => *line,
            Statement::Elif { line, .. } => *line,
            Statement::While { line, .. } => *line,
            Statement::For { line, .. } => *line,
            Statement::ForEach { line, .. } => *line,
            Statement::Break { line, .. } => *line,
            Statement::Continue { line, .. } => *line,
            Statement::Return(_, line, _) => *line,
            Statement::FunctionDefinition { line, .. } => *line,
            Statement::Import { line, .. } => *line,
            Statement::ClassDeclaration { line, .. } => *line,
            Statement::PropertyAssignment { line, .. } => *line,
            Statement::IndexAssignment { line, .. } => *line,
        }
    }

    pub fn col(&self) -> usize {
        match self {
            Statement::FunctionCall(c) => c.col,
            Statement::VariableAssignment(v) => v.col,
            Statement::If { col, .. } => *col,
            Statement::Else { col, .. } => *col,
            Statement::Elif { col, .. } => *col,
            Statement::While { col, .. } => *col,
            Statement::For { col, .. } => *col,
            Statement::ForEach { col, .. } => *col,
            Statement::Break { col, .. } => *col,
            Statement::Continue { col, .. } => *col,
            Statement::Return(_, _, col) => *col,
            Statement::FunctionDefinition { col, .. } => *col,
            Statement::Import { col, .. } => *col,
            Statement::ClassDeclaration { col, .. } => *col,
            Statement::PropertyAssignment { col, .. } => *col,
            Statement::IndexAssignment { col, .. } => *col,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ImportItem {
    pub source: String,
    pub alias: Option<String>,
}

#[derive(Debug)]
pub struct Program {
    pub statements: Vec<Statement>,
}

fn parse_primary(tokens: &[SpannedToken], i: &mut usize) -> Expression {
    if *i >= tokens.len() {
        panic!("Unexpected end of tokens while parsing expression");
    }

    let start_line = tokens[*i].line;
    let start_col = tokens[*i].col;

    let mut left = match &tokens[*i].token {
        Token::LeftParen => {
            *i += 1; // skip '('
            let expr = parse_expression(tokens, i);
            if *i >= tokens.len() || !matches!(tokens[*i].token, Token::RightParen) {
                panic!("Expected ')' after expression at line {}:{}", start_line, start_col);
            }
            *i += 1; // skip ')'
            expr
        }
        Token::LeftBracket => {
            *i += 1; // skip '['
            let mut elements = Vec::new();
            while *i < tokens.len() && !matches!(tokens[*i].token, Token::RightBracket) {
                elements.push(parse_expression(tokens, i));
                if *i < tokens.len() && matches!(tokens[*i].token, Token::Comma) {
                    *i += 1; // skip comma
                }
            }
            if *i >= tokens.len() || !matches!(tokens[*i].token, Token::RightBracket) {
                panic!("Expected ']' to close list literal at line {}:{}", start_line, start_col);
            }
            *i += 1; // skip ']'
            Expression::List(elements, start_line, start_col)
        }
        Token::String(s) => {
            let s = s.clone();
            *i += 1;
            Expression::String(s, start_line, start_col)
        }
        Token::Number(n) => {
            let n = *n;
            *i += 1;
            Expression::Number(n, start_line, start_col)
        }
        Token::Identifier(name) => {
            let mut expr = Expression::Variable(name.clone(), start_line, start_col);
            *i += 1;

            if *i < tokens.len() && matches!(tokens[*i].token, Token::LeftParen) {
                *i += 1; // skip '('
                let arguments = parse_arguments(tokens, i);
                if *i >= tokens.len() || !matches!(tokens[*i].token, Token::RightParen) {
                    panic!("Expected ')' after class instantiation arguments at line {}:{}", start_line, start_col);
                }
                *i += 1; // skip ')'
                expr = Expression::ObjectInstantiation {
                    class_name: name.clone(),
                    arguments,
                    line: start_line,
                    col: start_col,
                };
            }

            while *i < tokens.len() && matches!(tokens[*i].token, Token::Dot) {
                let dot_line = tokens[*i].line;
                let dot_col = tokens[*i].col;
                if *i + 1 >= tokens.len() {
                    panic!("Expected identifier after '.' at line {}:{}", dot_line, dot_col);
                }
                let next_spanned = &tokens[*i + 1];
                match &next_spanned.token {
                    Token::Identifier(f) => {
                        if *i + 2 < tokens.len() && matches!(tokens[*i + 2].token, Token::LeftParen) {
                            let method = f.clone();
                            *i += 3; // skip dot, method name, left paren
                            let arguments = parse_arguments(tokens, i);
                            if *i >= tokens.len() || !matches!(tokens[*i].token, Token::RightParen) {
                                panic!("Expected ')' to close method call {}.{} at line {}:{}", name, method, dot_line, dot_col);
                            }
                            *i += 1; // skip right paren
                            expr = Expression::MethodCall {
                                object: Box::new(expr),
                                method,
                                arguments,
                                line: dot_line,
                                col: dot_col,
                            };
                        } else {
                            let field = f.clone();
                            *i += 2;
                            expr = Expression::FieldAccess {
                                object: Box::new(expr),
                                field,
                                line: dot_line,
                                col: dot_col,
                            };
                        }
                    }
                    _ => panic!("Expected identifier after '.' at line {}:{}", dot_line, dot_col),
                }
            }
            expr
        }
        Token::Fn => {
            if *i + 1 < tokens.len() && matches!(tokens[*i + 1].token, Token::Dot) {
                let namespace = "fn".to_string();
                *i += 2;

                let function = match &tokens[*i].token {
                    Token::Identifier(f) => {
                        let f = f.clone();
                        *i += 1;
                        f
                    }
                    other => panic!("Expected function name after 'fn.', got {:?} at line {}:{}", other, start_line, start_col),
                };

                if *i >= tokens.len() || !matches!(tokens[*i].token, Token::LeftParen) {
                    panic!("Expected '(' after {}.{} at line {}:{}", namespace, function, start_line, start_col);
                }
                *i += 1;

                let arguments = parse_arguments(tokens, i);

                if *i >= tokens.len() || !matches!(tokens[*i].token, Token::RightParen) {
                    panic!("Expected ')' to close {}.{}(...) at line {}:{}", namespace, function, start_line, start_col);
                }
                *i += 1;

                Expression::Call {
                    namespace,
                    function,
                    arguments,
                    line: start_line,
                    col: start_col,
                }
            } else {
                panic!("Expected '.' after 'fn' at line {}:{}", start_line, start_col);
            }
        }
        other => panic!("Expected expression, got {:?} at line {}:{}", other, start_line, start_col),
    };

    while *i < tokens.len() && matches!(tokens[*i].token, Token::LeftBracket) {
        let bracket_line = tokens[*i].line;
        let bracket_col = tokens[*i].col;
        *i += 1; // skip '['
        let index = parse_expression(tokens, i);
        if *i >= tokens.len() || !matches!(tokens[*i].token, Token::RightBracket) {
            panic!("Expected ']' after index expression at line {}:{}", bracket_line, bracket_col);
        }
        *i += 1; // skip ']'
        left = Expression::IndexAccess {
            list: Box::new(left),
            index: Box::new(index),
            line: bracket_line,
            col: bracket_col,
        };
    }

    left
}

fn parse_expression(tokens: &[SpannedToken], i: &mut usize) -> Expression {
    parse_equality(tokens, i)
}

fn parse_equality(tokens: &[SpannedToken], i: &mut usize) -> Expression {
    let mut left = parse_comparison(tokens, i);

    while *i < tokens.len() {
        let op_line = tokens[*i].line;
        let op_col = tokens[*i].col;
        let operator = match &tokens[*i].token {
            Token::EqualEqual => Operator::Equal,
            Token::BangEqual => Operator::NotEqual,
            _ => break,
        };

        *i += 1;
        let right = parse_comparison(tokens, i);
        left = Expression::Binary {
            left: Box::new(left),
            operator,
            right: Box::new(right),
            line: op_line,
            col: op_col,
        };
    }

    left
}

fn parse_comparison(tokens: &[SpannedToken], i: &mut usize) -> Expression {
    let mut left = parse_term(tokens, i);

    while *i < tokens.len() {
        let op_line = tokens[*i].line;
        let op_col = tokens[*i].col;
        let operator = match &tokens[*i].token {
            Token::Greater => Operator::Greater,
            Token::GreaterEqual => Operator::GreaterEqual,
            Token::Less => Operator::Less,
            Token::LessEqual => Operator::LessEqual,
            _ => break,
        };

        *i += 1;
        let right = parse_term(tokens, i);
        left = Expression::Binary {
            left: Box::new(left),
            operator,
            right: Box::new(right),
            line: op_line,
            col: op_col,
        };
    }

    left
}

fn parse_term(tokens: &[SpannedToken], i: &mut usize) -> Expression {
    let mut left = parse_factor(tokens, i);

    while *i < tokens.len() {
        let op_line = tokens[*i].line;
        let op_col = tokens[*i].col;
        let operator = match &tokens[*i].token {
            Token::Plus => Operator::Add,
            Token::Minus => Operator::Subtract,
            _ => break,
        };

        *i += 1;
        let right = parse_factor(tokens, i);
        left = Expression::Binary {
            left: Box::new(left),
            operator,
            right: Box::new(right),
            line: op_line,
            col: op_col,
        };
    }

    left
}

fn parse_factor(tokens: &[SpannedToken], i: &mut usize) -> Expression {
    let mut left = parse_primary(tokens, i);

    while *i < tokens.len() {
        let op_line = tokens[*i].line;
        let op_col = tokens[*i].col;
        let operator = match &tokens[*i].token {
            Token::Star => Operator::Multiply,
            Token::Slash => Operator::Divide,
            _ => break,
        };

        *i += 1;
        let right = parse_primary(tokens, i);
        left = Expression::Binary {
            left: Box::new(left),
            operator,
            right: Box::new(right),
            line: op_line,
            col: op_col,
        };
    }

    left
}


fn parse_arguments(tokens: &[SpannedToken], i: &mut usize) -> Vec<Expression> {
    let mut arguments = Vec::new();
    while *i < tokens.len() && !matches!(tokens[*i].token, Token::RightParen) {
        arguments.push(parse_expression(tokens, i));
        if *i < tokens.len() && matches!(tokens[*i].token, Token::Comma) {
            *i += 1;
        }
    }
    arguments
}

fn parse_parameters(tokens: &[SpannedToken], i: &mut usize) -> Vec<String> {
    let mut params = Vec::new();
    while *i < tokens.len() && !matches!(tokens[*i].token, Token::RightParen) {
        match &tokens[*i].token {
            Token::Identifier(name) => {
                params.push(name.clone());
                *i += 1;
            }
            other => panic!("Expected parameter identifier, got {:?} at line {}:{}", other, tokens[*i].line, tokens[*i].col),
        }
        if *i < tokens.len() && matches!(tokens[*i].token, Token::Comma) {
            *i += 1;
        }
    }
    params
}

fn parse_statement(tokens: &[SpannedToken], current: &mut usize) -> Statement {
    if *current >= tokens.len() {
        panic!("Unexpected end of tokens");
    }

    let line = tokens[*current].line;
    let col = tokens[*current].col;

    match &tokens[*current].token {
        Token::Break => {
            *current += 1;
            Statement::Break { line, col }
        }
        Token::Continue => {
            *current += 1;
            Statement::Continue { line, col }
        }
        Token::Ans => {
            *current += 1;
            let val = parse_expression(tokens, current);
            Statement::Return(val, line, col)
        }
        Token::If => {
            *current += 1;
            if !matches!(tokens[*current].token, Token::LeftParen) {
                panic!("Expected '(' after 'if' at line {}:{}", line, col);
            }
            *current += 1;
            let condition = parse_expression(tokens, current);
            if !matches!(tokens[*current].token, Token::RightParen) {
                panic!("Expected ')' after if condition at line {}:{}", line, col);
            }
            *current += 1;
            let body = parse_block(tokens, current);
            Statement::If { condition, body, line, col }
        }
        Token::Elif => {
            *current += 1;
            if !matches!(tokens[*current].token, Token::LeftParen) {
                panic!("Expected '(' after 'elif' at line {}:{}", line, col);
            }
            *current += 1;
            let condition = parse_expression(tokens, current);
            if !matches!(tokens[*current].token, Token::RightParen) {
                panic!("Expected ')' after elif condition at line {}:{}", line, col);
            }
            *current += 1;
            let body = parse_block(tokens, current);
            Statement::Elif { condition, body, line, col }
        }
        Token::Else => {
            *current += 1;
            let body = parse_block(tokens, current);
            Statement::Else { body, line, col }
        }
        Token::While => {
            *current += 1;
            if !matches!(tokens[*current].token, Token::LeftParen) {
                panic!("Expected '(' after 'while' at line {}:{}", line, col);
            }
            *current += 1;
            let condition = parse_expression(tokens, current);
            if !matches!(tokens[*current].token, Token::RightParen) {
                panic!("Expected ')' after while condition at line {}:{}", line, col);
            }
            *current += 1;
            let body = parse_block(tokens, current);
            Statement::While { condition, body, line, col }
        }
        Token::For => {
            *current += 1; // skip 'for'

            // Check if for-each loop syntax without parens: for item in items { ... }
            if *current + 1 < tokens.len()
                && matches!(tokens[*current].token, Token::Identifier(_))
                && matches!(tokens[*current + 1].token, Token::In)
            {
                let variable = match &tokens[*current].token {
                    Token::Identifier(v) => v.clone(),
                    _ => unreachable!(),
                };
                *current += 2; // skip var and 'in'
                let iterable = parse_expression(tokens, current);
                let body = parse_block(tokens, current);
                return Statement::ForEach { variable, iterable, body, line, col };
            }

            // Check if for-each loop syntax with parens: for (item in items) { ... }
            if *current + 3 < tokens.len()
                && matches!(tokens[*current].token, Token::LeftParen)
                && matches!(tokens[*current + 1].token, Token::Identifier(_))
                && matches!(tokens[*current + 2].token, Token::In)
            {
                let variable = match &tokens[*current + 1].token {
                    Token::Identifier(v) => v.clone(),
                    _ => unreachable!(),
                };
                *current += 3; // skip '(', var, 'in'
                let iterable = parse_expression(tokens, current);
                if !matches!(tokens[*current].token, Token::RightParen) {
                    panic!("Expected ')' after for-in clause at line {}:{}", line, col);
                }
                *current += 1; // skip ')'
                let body = parse_block(tokens, current);
                return Statement::ForEach { variable, iterable, body, line, col };
            }

            // C-style for loop: for (init; cond; step) { ... }
            if !matches!(tokens[*current].token, Token::LeftParen) {
                panic!("Expected '(' or 'item in items' after 'for' at line {}:{}", line, col);
            }
            *current += 1;

            let init = parse_statement(tokens, current);
            if matches!(tokens[*current].token, Token::Semicolon) {
                *current += 1;
            }
            let condition = parse_expression(tokens, current);
            if matches!(tokens[*current].token, Token::Semicolon) {
                *current += 1;
            }
            let step = parse_statement(tokens, current);
            if !matches!(tokens[*current].token, Token::RightParen) {
                panic!("Expected ')' after for loop clause at line {}:{}", line, col);
            }
            *current += 1;
            let body = parse_block(tokens, current);
            Statement::For {
                init: Box::new(init),
                condition,
                step: Box::new(step),
                body,
                line,
                col,
            }
        }
        Token::Fn => {
            if *current + 1 >= tokens.len() || !matches!(tokens[*current + 1].token, Token::Dot) {
                panic!("Expected '.' after 'fn' at line {}:{}", line, col);
            }
            let name = match &tokens[*current + 2].token {
                Token::Identifier(n) => n.clone(),
                _ => panic!("Expected function name after 'fn.' at line {}:{}", line, col),
            };
            if *current + 3 >= tokens.len() || !matches!(tokens[*current + 3].token, Token::LeftParen) {
                panic!("Expected '(' after function name at line {}:{}", line, col);
            }
            
            let mut is_def = false;
            let mut scan = *current + 4;
            while scan < tokens.len() {
                if matches!(tokens[scan].token, Token::RightParen) {
                    if scan + 1 < tokens.len() && matches!(tokens[scan + 1].token, Token::LeftBrace) {
                        is_def = true;
                    }
                    break;
                }
                scan += 1;
            }
            
            if is_def {
                *current += 4;
                let parameters = parse_parameters(tokens, current);
                if !matches!(tokens[*current].token, Token::RightParen) {
                    panic!("Expected ')' after parameters at line {}:{}", line, col);
                }
                *current += 1;
                let body = parse_block(tokens, current);
                Statement::FunctionDefinition { name, parameters, body, line, col }
            } else {
                *current += 4;
                let arguments = parse_arguments(tokens, current);
                if !matches!(tokens[*current].token, Token::RightParen) {
                    panic!("Expected ')' to close call at line {}:{}", line, col);
                }
                *current += 1;
                Statement::FunctionCall(FunctionCall {
                    namespace: "fn".to_string(),
                    function: name,
                    arguments,
                    line,
                    col,
                })
            }
        }
        Token::Import => {
            *current += 1; // skip 'import'
            let mut is_namespace = false;
            if matches!(tokens[*current].token, Token::Namespace) {
                *current += 1; // skip optional 'namespace'
                is_namespace = true;
            }
            let mut imports = Vec::new();
            while *current < tokens.len() {
                let source = match &tokens[*current].token {
                    Token::Identifier(s) => {
                        if !is_namespace {
                            panic!("Standard namespaces must be imported with 'import namespace {}' at line {}:{}", s, line, col);
                        }
                        let valid = match s.as_str() {
                            "a" | "list" | "l" | "string" | "math" | "random" | "r" | "time" | "file" | "f" | "http" | "json" | "color" | "c" | "os" | "sqlite" | "sql" | "template" | "tpl" => true,
                            _ => false,
                        };
                        if !valid {
                            panic!("Unknown standard namespace: '{}' at line {}:{}", s, line, col);
                        }
                        let val = s.clone();
                        *current += 1;
                        val
                    }
                    Token::String(s) => {
                        if is_namespace {
                            panic!("File paths must be imported with 'import \"{}\"' (no 'namespace' keyword) at line {}:{}", s, line, col);
                        }
                        let val = s.clone();
                        *current += 1;
                        val
                    }
                    other => panic!("Expected module name or file path string, got {:?} at line {}:{}", other, line, col),
                };
                let alias = if *current < tokens.len() && matches!(tokens[*current].token, Token::As) {
                    *current += 1;
                    match &tokens[*current].token {
                        Token::Identifier(a) => {
                            let val = a.clone();
                            *current += 1;
                            Some(val)
                        }
                        _other => panic!("Expected alias identifier after 'as' at line {}:{}", line, col),
                    }
                } else {
                    None
                };
                imports.push(ImportItem { source, alias });
                if *current < tokens.len() && matches!(tokens[*current].token, Token::Comma) {
                    *current += 1;
                } else {
                    break;
                }
            }
            Statement::Import { imports, is_namespace, line, col }
        }
        Token::Class => {
            *current += 1;
            if !matches!(tokens[*current].token, Token::Dot) {
                panic!("Expected '.' after 'class' at line {}:{}", line, col);
            }
            *current += 1;
            let class_name = match &tokens[*current].token {
                Token::Identifier(name) => name.clone(),
                other => panic!("Expected class name after 'class.', got {:?} at line {}:{}", other, line, col),
            };
            *current += 1;
            if !matches!(tokens[*current].token, Token::LeftBrace) {
                panic!("Expected '{{' after class name at line {}:{}", line, col);
            }
            *current += 1;

            let mut methods = std::collections::HashMap::new();
            while *current < tokens.len() && !matches!(tokens[*current].token, Token::RightBrace) {
                let m_line = tokens[*current].line;
                let m_col = tokens[*current].col;
                if matches!(tokens[*current].token, Token::Fn) {
                    if *current + 1 >= tokens.len() || !matches!(tokens[*current + 1].token, Token::Dot) {
                        panic!("Expected '.' after 'fn' in class method at line {}:{}", m_line, m_col);
                    }
                    let method_name = match &tokens[*current + 2].token {
                        Token::Identifier(n) => n.clone(),
                        _ => panic!("Expected method name after 'fn.' at line {}:{}", m_line, m_col),
                    };
                    if *current + 3 >= tokens.len() || !matches!(tokens[*current + 3].token, Token::LeftParen) {
                        panic!("Expected '(' after method name at line {}:{}", m_line, m_col);
                    }
                    *current += 4;
                    let parameters = parse_parameters(tokens, current);
                    if !matches!(tokens[*current].token, Token::RightParen) {
                        panic!("Expected ')' after parameters at line {}:{}", m_line, m_col);
                    }
                    *current += 1;
                    let body = parse_block(tokens, current);
                    methods.insert(method_name.clone(), MethodDefinition {
                        name: method_name,
                        parameters,
                        body,
                        line: m_line,
                        col: m_col,
                    });
                } else {
                    panic!("Expected method definition starting with 'fn.' inside class at line {}:{}", m_line, m_col);
                }
            }

            if !matches!(tokens[*current].token, Token::RightBrace) {
                panic!("Expected '}}' at end of class declaration at line {}:{}", line, col);
            }
            *current += 1;

            Statement::ClassDeclaration {
                name: class_name,
                methods,
                line,
                col,
            }
        }
        _ => {
            if *current + 1 >= tokens.len() {
                panic!("Unexpected end of tokens at line {}:{}", line, col);
            }
            match &tokens[*current + 1].token {
                Token::Dot => {
                    let object = match &tokens[*current].token {
                        Token::Identifier(name) => name.clone(),
                        _ => panic!("Expected object identifier at line {}:{}", line, col),
                    };
                    let property_or_func = match &tokens[*current + 2].token {
                        Token::Identifier(name) => name.clone(),
                        _ => panic!("Expected property or function name after '.' at line {}:{}", line, col),
                    };
                    if matches!(tokens[*current + 3].token, Token::Equals) {
                        let mut i = *current + 4;
                        let value = parse_expression(tokens, &mut i);
                        *current = i;
                        Statement::PropertyAssignment {
                            object,
                            property: property_or_func,
                            value,
                            line,
                            col,
                        }
                    } else if matches!(tokens[*current + 3].token, Token::LeftParen) {
                        let mut i = *current + 4;
                        let arguments = parse_arguments(tokens, &mut i);
                        if !matches!(tokens[i].token, Token::RightParen) {
                            panic!("Expected ')' to close {}.{}(...) at line {}:{}", object, property_or_func, line, col);
                        }
                        i += 1;
                        *current = i;
                        Statement::FunctionCall(FunctionCall {
                            namespace: object,
                            function: property_or_func,
                            arguments,
                            line,
                            col,
                        })
                    } else {
                        panic!("Expected '(' or '=' after {}.{} at line {}:{}", object, property_or_func, line, col);
                    }
                }
                Token::LeftBracket => {
                    let list_var = match &tokens[*current].token {
                        Token::Identifier(name) => Expression::Variable(name.clone(), line, col),
                        _ => panic!("Expected variable for index assignment at line {}:{}", line, col),
                    };
                    *current += 2;
                    let index = parse_expression(tokens, current);
                    if !matches!(tokens[*current].token, Token::RightBracket) {
                        panic!("Expected ']' after index in assignment at line {}:{}", line, col);
                    }
                    *current += 1;
                    if !matches!(tokens[*current].token, Token::Equals) {
                        panic!("Expected '=' after ']' in index assignment at line {}:{}", line, col);
                    }
                    *current += 1;
                    let value = parse_expression(tokens, current);
                    Statement::IndexAssignment { list: list_var, index, value, line, col }
                }
                Token::LeftParen => {
                    let function = match &tokens[*current].token {
                        Token::Identifier(name) => name.clone(),
                        _ => panic!("Expected function identifier at line {}:{}", line, col),
                    };
                    let mut i = *current + 2;
                    let arguments = parse_arguments(tokens, &mut i);
                    if !matches!(tokens[i].token, Token::RightParen) {
                        panic!("Expected ')' to close {}(...) at line {}:{}", function, line, col);
                    }
                    i += 1;
                    *current = i;
                    Statement::FunctionCall(FunctionCall {
                        namespace: String::new(),
                        function,
                        arguments,
                        line,
                        col,
                    })
                }
                Token::Equals => {
                    let variable = match &tokens[*current].token {
                        Token::Identifier(name) => name.clone(),
                        _ => panic!("Expected variable name at line {}:{}", line, col),
                    };
                    let mut i = *current + 2;
                    let value = parse_expression(tokens, &mut i);
                    *current = i;
                    Statement::VariableAssignment(VariableAssignment { variable, value, line, col })
                }
                other => panic!("Unknown statement — unexpected token {:?} at line {}:{}", other, line, col),
            }
        }
    }
}

pub fn parse(tokens: &[SpannedToken]) -> Program {
    let mut statements = Vec::new();
    let mut current = 0;

    while current < tokens.len() {
        statements.push(parse_statement(tokens, &mut current));
    }

    Program { statements }
}

pub fn parse_block(tokens: &[SpannedToken], current: &mut usize) -> Vec<Statement> {
    let mut statements = Vec::new();
    if !matches!(tokens[*current].token, Token::LeftBrace) {
        panic!("Expected '{{' at line {}:{}", tokens[*current].line, tokens[*current].col);
    }
    *current += 1;
    while !matches!(tokens[*current].token, Token::RightBrace) {
        statements.push(parse_statement(tokens, current));
    }
    *current += 1;  
    statements
}