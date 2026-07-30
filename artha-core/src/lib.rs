pub mod lexer;
pub mod parser;
pub mod interpret;

pub use interpret::{VM, Value, Chunk, Compiler};

/// Run a single source string with a fresh VM instance.
pub fn run_source(source: &str) {
    let tokens = lexer::lex(source);
    let program = parser::parse(&tokens);
    interpret::interpret(program);
}

/// Run a source file with a specified filename for error messages.
pub fn run_source_file(source: &str, file_name: &str) {
    let tokens = lexer::lex(source);
    let program = parser::parse(&tokens);
    interpret::interpret_file(program, file_name);
}

/// Run a source string reusing an existing VM instance (useful for REPL state persistence).
pub fn run_source_with_vm(source: &str, vm: &mut VM) {
    let tokens = lexer::lex(source);
    let program = parser::parse(&tokens);
    let chunk = Compiler::compile_program(program);
    vm.execute(&chunk);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_duplicate_and_nested_imports() {
        let mut vm = VM::default();
        let code = r#"
            import "hero.artha"
            import "dungeon.artha"
            import "shop.artha"
            import "save.artha"
            import "ascii.artha"

            h = Hero("Tester", "Warrior")
            ans h.get_atk()
        "#;
        let tokens = lexer::lex(code);
        let program = parser::parse(&tokens);
        let chunk = Compiler::compile_program(program);
        let res = vm.execute(&chunk);
        assert_eq!(res, Value::Number(15));
    }

    #[test]
    fn test_loop_memory_efficiency() {
        let mut vm = VM::default();
        let code = r#"
            import "hero.artha"
            import "ascii.artha"

            ascii = AsciiArt()
            hero = Hero("SpeedTest", "Paladin")

            i = 0
            while (i < 10000) {
                hero.get_atk()
                hero.get_def()
                i = i + 1
            }
            ans hero.get_atk()
        "#;
        let tokens = lexer::lex(code);
        let program = parser::parse(&tokens);
        let chunk = Compiler::compile_program(program);
        let res = vm.execute(&chunk);
        assert_eq!(res, Value::Number(14));
    }
}
