#[derive(Debug)]
pub enum Token {
    Identifier(String),
    Dot,
    LeftParen,
    RightParen,
    String(String),
    Equals,
    Number(i64),
    Comma,
    If,
    Else,
    Elif,
    RightBrace,
    LeftBrace,
}

pub fn lex(source: &str) -> Vec<Token> {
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
