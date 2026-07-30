use std::collections::{HashMap, HashSet};
use std::io::{self, Write};
use std::thread;
use std::time::Duration;
use rand::Rng;
use std::cell::RefCell;
use std::rc::Rc;
use std::fs;
use std::path::PathBuf;

use crate::lexer;
use crate::parser::{self, Program, Statement, Expression, Operator};

pub fn format_value(val: &Value) -> String {
    match val {
        Value::String(s) => s.to_string(),
        Value::Number(n) => n.to_string(),
        Value::Response { body, .. } => body.to_string(),
        Value::JsonObject(_) => "[Object]".to_string(),
        Value::Instance(inst) => format!("[Instance of {}]", inst.borrow().class_name),
        Value::Nil => "nil".to_string(),
        Value::List(l) => {
            let items: Vec<String> = l.borrow().iter().map(|item| {
                if let Value::String(s) = item {
                    format!("\"{}\"", s)
                } else {
                    format_value(item)
                }
            }).collect();
            format!("[{}]", items.join(", "))
        }
    }
}

#[derive(Clone, Debug)]
pub struct ClassDefinition {
    pub name: Rc<str>,
    pub methods: HashMap<Rc<str>, UserMethodChunk>,
}

#[derive(Clone, Debug)]
pub struct ClassInstance {
    pub class_name: Rc<str>,
    pub properties: HashMap<Rc<str>, Value>,
}

#[derive(Clone, Debug)]
pub enum Value {
    Nil,
    Number(i64),
    String(Rc<str>),
    Response {
        body: Rc<str>,
        status: i64,
    },
    JsonObject(Rc<RefCell<HashMap<Rc<str>, Value>>>),
    Instance(Rc<RefCell<ClassInstance>>),
    List(Rc<RefCell<Vec<Value>>>),
}

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Value::Nil, Value::Nil) => true,
            (Value::Number(a), Value::Number(b)) => a == b,
            (Value::String(a), Value::String(b)) => a == b,
            (Value::Response { body: b1, status: s1 }, Value::Response { body: b2, status: s2 }) => b1 == b2 && s1 == s2,
            (Value::Instance(a), Value::Instance(b)) => Rc::ptr_eq(a, b),
            (Value::List(a), Value::List(b)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }
}

#[derive(Clone, Debug)]
pub struct UserMethodChunk {
    pub parameters: Vec<Rc<str>>,
    pub chunk: Chunk,
}

#[derive(Clone, Debug)]
pub enum OpCode {
    Constant(Value),
    LoadVar(Rc<str>),
    StoreVar(Rc<str>),
    LoadProperty(Rc<str>),
    StoreProperty(Rc<str>),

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

    Jump(usize),
    JumpIfFalse(usize),
    Loop(usize),
    LineInfo(usize, usize),

    BuildList(usize),
    LoadIndex,
    StoreIndex,

    Call {
        namespace: Rc<str>,
        function: Rc<str>,
        arg_count: usize,
    },
    Instantiate {
        class_name: Rc<str>,
        arg_count: usize,
    },
    UserFuncDecl {
        name: Rc<str>,
        parameters: Vec<Rc<str>>,
        chunk: Chunk,
    },
    ClassDecl {
        name: Rc<str>,
        methods: HashMap<Rc<str>, UserMethodChunk>,
    },
    ImportNamespace {
        source: Rc<str>,
        alias: Rc<str>,
        is_namespace: bool,
    },

    Pop,
    Return,
}

#[derive(Clone, Debug, Default)]
pub struct Chunk {
    pub code: Vec<OpCode>,
}

fn json_value_to_value(jv: serde_json::Value) -> Value {
    match jv {
        serde_json::Value::Null => Value::String(Rc::<str>::from("")),
        serde_json::Value::Bool(b) => Value::Number(b as i64),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Value::Number(i)
            } else if let Some(f) = n.as_f64() {
                Value::Number(f as i64)
            } else {
                Value::Number(0)
            }
        }
        serde_json::Value::String(s) => Value::String(Rc::<str>::from(s)),
        serde_json::Value::Array(arr) => {
            let vec: Vec<Value> = arr.into_iter().map(json_value_to_value).collect();
            Value::List(Rc::new(RefCell::new(vec)))
        }
        serde_json::Value::Object(map) => {
            let mut hm = HashMap::new();
            for (k, v) in map {
                hm.insert(Rc::<str>::from(k), json_value_to_value(v));
            }
            Value::JsonObject(Rc::new(RefCell::new(hm)))
        }
    }
}

fn value_to_json_value(v: Value) -> serde_json::Value {
    match v {
        Value::Nil => serde_json::Value::Null,
        Value::String(s) => serde_json::Value::String(s.to_string()),
        Value::Number(n) => serde_json::Value::Number(n.into()),
        Value::Response { body, status } => {
            let mut map = serde_json::Map::new();
            map.insert("body".to_string(), serde_json::Value::String(body.to_string()));
            map.insert("status".to_string(), serde_json::Value::Number(status.into()));
            serde_json::Value::Object(map)
        }
        Value::JsonObject(map) => {
            let mut jmap = serde_json::Map::new();
            for (k, val) in map.borrow().iter() {
                jmap.insert(k.to_string(), value_to_json_value(val.clone()));
            }
            serde_json::Value::Object(jmap)
        }
        Value::Instance(instance) => {
            serde_json::Value::String(format!("[Instance of {}]", instance.borrow().class_name))
        }
        Value::List(l) => {
            let arr: Vec<serde_json::Value> = l.borrow().iter().cloned().map(value_to_json_value).collect();
            serde_json::Value::Array(arr)
        }
    }
}

unsafe fn call_dynamic_lib(lib_path: &str, function_name: &str, arguments: Vec<Value>) -> Value {
    use std::ffi::{CStr, CString};
    use std::os::raw::c_char;
    use libloading::Library;

    let mut json_args = Vec::new();
    for arg in arguments {
        json_args.push(value_to_json_value(arg));
    }

    let json_str = serde_json::to_string(&serde_json::Value::Array(json_args))
        .unwrap_or_else(|_| "[]".to_string());

    let c_json_str = CString::new(json_str).expect("Failed to create CString");

    let lib = unsafe {
        Library::new(lib_path)
            .unwrap_or_else(|e| panic!("Failed to load dynamic library '{}': {}", lib_path, e))
    };

    let func: libloading::Symbol<unsafe extern "C" fn(*const c_char) -> *mut c_char> = unsafe {
        lib.get(function_name.as_bytes())
            .unwrap_or_else(|e| panic!("Failed to find function '{}' in library: {}", function_name, e))
    };

    let res_ptr = unsafe { func(c_json_str.as_ptr()) };
    if res_ptr.is_null() {
        return Value::String(Rc::<str>::from(""));
    }

    let res_c_str = unsafe { CStr::from_ptr(res_ptr) };
    let res_str = res_c_str.to_string_lossy().into_owned();

    if let Ok(jv) = serde_json::from_str::<serde_json::Value>(&res_str) {
        json_value_to_value(jv)
    } else {
        Value::String(Rc::<str>::from(res_str))
    }
}

pub struct LoopScope {
    pub break_jumps: Vec<usize>,
    pub continue_jumps: Vec<usize>,
}

pub struct Compiler {
    pub loop_stack: Vec<LoopScope>,
    pub temp_counter: usize,
}

impl Compiler {
    pub fn new() -> Self {
        Compiler {
            loop_stack: Vec::new(),
            temp_counter: 0,
        }
    }

    pub fn compile_program(program: Program) -> Chunk {
        let mut compiler = Compiler::new();
        let mut chunk = Chunk::default();
        for stmt in program.statements {
            compiler.compile_statement(stmt, &mut chunk);
        }
        chunk
    }

    fn compile_statement(&mut self, stmt: Statement, chunk: &mut Chunk) {
        let line = stmt.line();
        let col = stmt.col();
        chunk.code.push(OpCode::LineInfo(line, col));

        match stmt {
            Statement::VariableAssignment(var) => {
                self.compile_expression(var.value, chunk);
                chunk.code.push(OpCode::StoreVar(Rc::<str>::from(var.variable)));
            }
            Statement::PropertyAssignment { object, property, value, .. } => {
                self.compile_expression(value, chunk);
                chunk.code.push(OpCode::LoadVar(Rc::<str>::from(object)));
                chunk.code.push(OpCode::StoreProperty(Rc::<str>::from(property)));
            }
            Statement::FunctionCall(call) => {
                let arg_count = call.arguments.len();
                for arg in call.arguments {
                    self.compile_expression(arg, chunk);
                }
                chunk.code.push(OpCode::Call {
                    namespace: Rc::<str>::from(call.namespace),
                    function: Rc::<str>::from(call.function),
                    arg_count,
                });
                chunk.code.push(OpCode::Pop);
            }
            Statement::If { condition, body, .. } => {
                self.compile_expression(condition, chunk);
                let jump_false_idx = chunk.code.len();
                chunk.code.push(OpCode::JumpIfFalse(0));

                for b_stmt in body {
                    self.compile_statement(b_stmt, chunk);
                }

                let target_idx = chunk.code.len();
                chunk.code[jump_false_idx] = OpCode::JumpIfFalse(target_idx);
            }
            Statement::Elif { condition, body, .. } => {
                self.compile_expression(condition, chunk);
                let jump_false_idx = chunk.code.len();
                chunk.code.push(OpCode::JumpIfFalse(0));

                for b_stmt in body {
                    self.compile_statement(b_stmt, chunk);
                }

                let target_idx = chunk.code.len();
                chunk.code[jump_false_idx] = OpCode::JumpIfFalse(target_idx);
            }
            Statement::Else { body, .. } => {
                for b_stmt in body {
                    self.compile_statement(b_stmt, chunk);
                }
            }
            Statement::While { condition, body, .. } => {
                let loop_start = chunk.code.len();
                self.compile_expression(condition, chunk);
                let jump_false_idx = chunk.code.len();
                chunk.code.push(OpCode::JumpIfFalse(0));

                self.loop_stack.push(LoopScope {
                    break_jumps: Vec::new(),
                    continue_jumps: Vec::new(),
                });

                for b_stmt in body {
                    self.compile_statement(b_stmt, chunk);
                }

                chunk.code.push(OpCode::Loop(loop_start));
                let target_idx = chunk.code.len();
                chunk.code[jump_false_idx] = OpCode::JumpIfFalse(target_idx);

                let scope = self.loop_stack.pop().unwrap();
                for c_idx in scope.continue_jumps {
                    chunk.code[c_idx] = OpCode::Jump(loop_start);
                }
                for b_idx in scope.break_jumps {
                    chunk.code[b_idx] = OpCode::Jump(target_idx);
                }
            }
            Statement::For { init, condition, step, body, .. } => {
                self.compile_statement(*init, chunk);
                let cond_start = chunk.code.len();
                self.compile_expression(condition, chunk);
                let jump_false_idx = chunk.code.len();
                chunk.code.push(OpCode::JumpIfFalse(0));

                self.loop_stack.push(LoopScope {
                    break_jumps: Vec::new(),
                    continue_jumps: Vec::new(),
                });

                for b_stmt in body {
                    self.compile_statement(b_stmt, chunk);
                }

                let scope = self.loop_stack.pop().unwrap();
                let step_start = chunk.code.len();
                for c_idx in scope.continue_jumps {
                    chunk.code[c_idx] = OpCode::Jump(step_start);
                }

                self.compile_statement(*step, chunk);
                chunk.code.push(OpCode::Loop(cond_start));

                let target_idx = chunk.code.len();
                chunk.code[jump_false_idx] = OpCode::JumpIfFalse(target_idx);

                for b_idx in scope.break_jumps {
                    chunk.code[b_idx] = OpCode::Jump(target_idx);
                }
            }
            Statement::ForEach { variable, iterable, body, line, col } => {
                self.temp_counter += 1;
                let list_var = format!("__iter_{}", self.temp_counter);
                let idx_var = format!("__idx_{}", self.temp_counter);

                // __iter = iterable
                self.compile_statement(Statement::VariableAssignment(parser::VariableAssignment {
                    variable: list_var.clone(),
                    value: iterable,
                    line,
                    col,
                }), chunk);

                // __idx = 0
                self.compile_statement(Statement::VariableAssignment(parser::VariableAssignment {
                    variable: idx_var.clone(),
                    value: Expression::Number(0, line, col),
                    line,
                    col,
                }), chunk);

                let cond_start = chunk.code.len();

                // __idx < list.len(__iter)
                self.compile_expression(Expression::Binary {
                    left: Box::new(Expression::Variable(idx_var.clone(), line, col)),
                    operator: Operator::Less,
                    right: Box::new(Expression::Call {
                        namespace: "list".to_string(),
                        function: "len".to_string(),
                        arguments: vec![Expression::Variable(list_var.clone(), line, col)],
                        line,
                        col,
                    }),
                    line,
                    col,
                }, chunk);

                let jump_false_idx = chunk.code.len();
                chunk.code.push(OpCode::JumpIfFalse(0));

                // variable = __iter[__idx]
                self.compile_statement(Statement::VariableAssignment(parser::VariableAssignment {
                    variable: variable.clone(),
                    value: Expression::IndexAccess {
                        list: Box::new(Expression::Variable(list_var.clone(), line, col)),
                        index: Box::new(Expression::Variable(idx_var.clone(), line, col)),
                        line,
                        col,
                    },
                    line,
                    col,
                }), chunk);

                self.loop_stack.push(LoopScope {
                    break_jumps: Vec::new(),
                    continue_jumps: Vec::new(),
                });

                for b_stmt in body {
                    self.compile_statement(b_stmt, chunk);
                }

                let scope = self.loop_stack.pop().unwrap();
                let step_start = chunk.code.len();
                for c_idx in scope.continue_jumps {
                    chunk.code[c_idx] = OpCode::Jump(step_start);
                }

                // __idx = __idx + 1
                self.compile_statement(Statement::VariableAssignment(parser::VariableAssignment {
                    variable: idx_var.clone(),
                    value: Expression::Binary {
                        left: Box::new(Expression::Variable(idx_var.clone(), line, col)),
                        operator: Operator::Add,
                        right: Box::new(Expression::Number(1, line, col)),
                        line,
                        col,
                    },
                    line,
                    col,
                }), chunk);

                chunk.code.push(OpCode::Loop(cond_start));

                let target_idx = chunk.code.len();
                chunk.code[jump_false_idx] = OpCode::JumpIfFalse(target_idx);

                for b_idx in scope.break_jumps {
                    chunk.code[b_idx] = OpCode::Jump(target_idx);
                }
            }
            Statement::Break { line, col } => {
                let jump_idx = chunk.code.len();
                chunk.code.push(OpCode::Jump(0));
                if let Some(scope) = self.loop_stack.last_mut() {
                    scope.break_jumps.push(jump_idx);
                } else {
                    panic!("'break' outside of loop at line {}:{}", line, col);
                }
            }
            Statement::Continue { line, col } => {
                let jump_idx = chunk.code.len();
                chunk.code.push(OpCode::Jump(0));
                if let Some(scope) = self.loop_stack.last_mut() {
                    scope.continue_jumps.push(jump_idx);
                } else {
                    panic!("'continue' outside of loop at line {}:{}", line, col);
                }
            }
            Statement::Return(expr, ..) => {
                self.compile_expression(expr, chunk);
                chunk.code.push(OpCode::Return);
            }
            Statement::FunctionDefinition { name, parameters, body, .. } => {
                let mut method_compiler = Compiler::new();
                let mut method_chunk = Chunk::default();
                for b_stmt in body {
                    method_compiler.compile_statement(b_stmt, &mut method_chunk);
                }
                let parameters_rc: Vec<Rc<str>> = parameters.into_iter().map(Rc::<str>::from).collect();
                chunk.code.push(OpCode::UserFuncDecl {
                    name: Rc::<str>::from(name),
                    parameters: parameters_rc,
                    chunk: method_chunk,
                });
            }
            Statement::ClassDeclaration { name, methods, .. } => {
                let mut compiled_methods = HashMap::new();
                for (m_name, m_def) in methods {
                    let mut m_compiler = Compiler::new();
                    let mut m_chunk = Chunk::default();
                    for b_stmt in m_def.body {
                        m_compiler.compile_statement(b_stmt, &mut m_chunk);
                    }
                    let params_rc: Vec<Rc<str>> = m_def.parameters.into_iter().map(Rc::<str>::from).collect();
                    compiled_methods.insert(Rc::<str>::from(m_name), UserMethodChunk {
                        parameters: params_rc,
                        chunk: m_chunk,
                    });
                }
                chunk.code.push(OpCode::ClassDecl {
                    name: Rc::<str>::from(name),
                    methods: compiled_methods,
                });
            }
            Statement::Import { imports, is_namespace, .. } => {
                for imp in imports {
                    let source: Rc<str> = Rc::<str>::from(imp.source);
                    let alias: Rc<str> = imp.alias.map(Rc::<str>::from).unwrap_or_else(|| {
                        let path = std::path::Path::new(source.as_ref());
                        if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                            Rc::<str>::from(stem)
                        } else {
                            source.clone()
                        }
                    });
                    chunk.code.push(OpCode::ImportNamespace { source, alias, is_namespace: is_namespace });
                }
            }
            Statement::IndexAssignment { list, index, value, .. } => {
                self.compile_expression(list, chunk);
                self.compile_expression(index, chunk);
                self.compile_expression(value, chunk);
                chunk.code.push(OpCode::StoreIndex);
            }
        }
    }

    fn compile_expression(&mut self, expr: Expression, chunk: &mut Chunk) {
        let line = expr.line();
        let col = expr.col();
        chunk.code.push(OpCode::LineInfo(line, col));

        match expr {
            Expression::List(elements, ..) => {
                let count = elements.len();
                for elem in elements {
                    self.compile_expression(elem, chunk);
                }
                chunk.code.push(OpCode::BuildList(count));
            }
            Expression::IndexAccess { list, index, .. } => {
                self.compile_expression(*list, chunk);
                self.compile_expression(*index, chunk);
                chunk.code.push(OpCode::LoadIndex);
            }
            Expression::String(s, ..) => {
                chunk.code.push(OpCode::Constant(Value::String(Rc::<str>::from(s))));
            }
            Expression::Number(n, ..) => {
                chunk.code.push(OpCode::Constant(Value::Number(n)));
            }
            Expression::Variable(name, ..) => {
                chunk.code.push(OpCode::LoadVar(Rc::<str>::from(name)));
            }
            Expression::ObjectInstantiation { class_name, arguments, .. } => {
                let arg_count = arguments.len();
                for arg in arguments {
                    self.compile_expression(arg, chunk);
                }
                chunk.code.push(OpCode::Instantiate {
                    class_name: Rc::<str>::from(class_name),
                    arg_count,
                });
            }
            Expression::MethodCall { object, method, arguments, .. } => {
                let arg_count = arguments.len();
                if let Expression::Variable(ref ns, ..) = *object {
                    for arg in arguments {
                        self.compile_expression(arg, chunk);
                    }
                    chunk.code.push(OpCode::Call {
                        namespace: Rc::<str>::from(ns.clone()),
                        function: Rc::<str>::from(method),
                        arg_count,
                    });
                } else {
                    self.compile_expression(*object, chunk);
                    for arg in arguments {
                        self.compile_expression(arg, chunk);
                    }
                    chunk.code.push(OpCode::Call {
                        namespace: Rc::<str>::from(""),
                        function: Rc::<str>::from(method),
                        arg_count,
                    });
                }
            }
            Expression::Call { namespace, function, arguments, .. } => {
                let arg_count = arguments.len();
                for arg in arguments {
                    self.compile_expression(arg, chunk);
                }
                chunk.code.push(OpCode::Call {
                    namespace: Rc::<str>::from(namespace),
                    function: Rc::<str>::from(function),
                    arg_count,
                });
            }
            Expression::FieldAccess { object, field, .. } => {
                self.compile_expression(*object, chunk);
                chunk.code.push(OpCode::LoadProperty(Rc::<str>::from(field)));
            }
            Expression::Binary { left, operator, right, .. } => {
                self.compile_expression(*left, chunk);
                self.compile_expression(*right, chunk);
                match operator {
                    Operator::Add => chunk.code.push(OpCode::Add),
                    Operator::Subtract => chunk.code.push(OpCode::Subtract),
                    Operator::Multiply => chunk.code.push(OpCode::Multiply),
                    Operator::Divide => chunk.code.push(OpCode::Divide),
                    Operator::Equal => chunk.code.push(OpCode::Equal),
                    Operator::NotEqual => chunk.code.push(OpCode::NotEqual),
                    Operator::Greater => chunk.code.push(OpCode::Greater),
                    Operator::GreaterEqual => chunk.code.push(OpCode::GreaterEqual),
                    Operator::Less => chunk.code.push(OpCode::Less),
                    Operator::LessEqual => chunk.code.push(OpCode::LessEqual),
                }
            }
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct VMState {
    pub functions: HashMap<Rc<str>, (Vec<Rc<str>>, Chunk)>,
    pub classes: HashMap<Rc<str>, ClassDefinition>,
    pub imported: HashMap<Rc<str>, Rc<str>>,
    pub imported_files: HashSet<PathBuf>,
    pub call_depth: usize,
    pub logs: Vec<String>,
}

/// Maximum call depth before erroring out (prevents stack overflow / RAM exhaustion)
const MAX_CALL_DEPTH: usize = 512;
/// Maximum VM stack size before erroring out (prevents unbounded memory growth)
const MAX_STACK_SIZE: usize = 10_000;

pub struct VM {
    pub stack: Vec<Value>,
    pub variables: HashMap<Rc<str>, Value>,
    pub shared: Rc<RefCell<VMState>>,
    pub current_file: String,
    pub current_line: usize,
    pub current_col: usize,
}

impl Default for VM {
    fn default() -> Self {
        let mut variables = HashMap::new();
        variables.insert(Rc::<str>::from("nil"), Value::Nil);
        variables.insert(Rc::<str>::from("null"), Value::Nil);
        VM {
            stack: Vec::with_capacity(16),
            variables,
            shared: Rc::new(RefCell::new(VMState::default())),
            current_file: String::new(),
            current_line: 0,
            current_col: 0,
        }
    }
}

impl VM {
    pub fn raise_error(&self, msg: &str) -> ! {
        let file = if self.current_file.is_empty() {
            "game.art"
        } else {
            &self.current_file
        };
        eprintln!("Error: {}\n--> {}:{}:{}", msg, file, self.current_line, self.current_col);
        std::process::exit(1);
    }

    fn spawn_child(&self) -> Self {
        let mut variables = HashMap::new();
        variables.insert(Rc::<str>::from("nil"), Value::Nil);
        variables.insert(Rc::<str>::from("null"), Value::Nil);
        VM {
            stack: Vec::with_capacity(16),
            variables,
            shared: self.shared.clone(),
            current_file: self.current_file.clone(),
            current_line: self.current_line,
            current_col: self.current_col,
        }
    }

    pub fn execute(&mut self, chunk: &Chunk) -> Value {
        // Track call depth to prevent infinite recursion
        {
            let mut shared = self.shared.borrow_mut();
            shared.call_depth += 1;
            if shared.call_depth > MAX_CALL_DEPTH {
                drop(shared);
                self.raise_error(&format!("Maximum call depth ({}) exceeded — possible infinite recursion", MAX_CALL_DEPTH));
            }
        }

        let mut pc = 0;
        let code = &chunk.code;
        let mut last_val = Value::Nil;

        while pc < code.len() {
            // Guard against unbounded stack growth
            if self.stack.len() > MAX_STACK_SIZE {
                self.shared.borrow_mut().call_depth -= 1;
                self.raise_error(&format!("VM stack size exceeded {} — possible memory leak in program", MAX_STACK_SIZE));
            }
            match &code[pc] {
                OpCode::LineInfo(line, col) => {
                    self.current_line = *line;
                    self.current_col = *col;
                    pc += 1;
                }
                OpCode::Constant(val) => {
                    self.stack.push(val.clone());
                    pc += 1;
                }
                OpCode::LoadVar(name) => {
                    let val = match self.variables.get(name) {
                        Some(v) => v.clone(),
                        None => self.raise_error(&format!("Undefined variable '{}'", name)),
                    };
                    self.stack.push(val);
                    pc += 1;
                }
                OpCode::StoreVar(name) => {
                    let val = self.stack.pop().unwrap_or(Value::Nil);
                    self.variables.insert(name.clone(), val.clone());
                    last_val = val;
                    pc += 1;
                }
                OpCode::LoadProperty(prop) => {
                    let obj_val = self.stack.pop().expect("Stack underflow");
                    match obj_val {
                        Value::Instance(instance) => {
                            let val = match instance.borrow().properties.get(prop).cloned() {
                                Some(v) => v,
                                None => self.raise_error(&format!("Property '{}' not found on object", prop)),
                            };
                            self.stack.push(val);
                        }
                        Value::Response { body, status } => {
                            if prop.as_ref() == "body" {
                                self.stack.push(Value::String(body));
                            } else if prop.as_ref() == "status" {
                                self.stack.push(Value::Number(status));
                            } else {
                                self.raise_error(&format!("Unknown field '{}' on Response", prop));
                            }
                        }
                        Value::JsonObject(map) => {
                            let val = match map.borrow().get(prop).cloned() {
                                Some(v) => v,
                                None => self.raise_error(&format!("Field '{}' not found in JSON object", prop)),
                            };
                            self.stack.push(val);
                        }
                        _ => self.raise_error(&format!("Cannot access field '{}' on non-object value", prop)),
                    }
                    pc += 1;
                }
                OpCode::StoreProperty(prop) => {
                    let obj_val = self.stack.pop().expect("Stack underflow for object");
                    let val = self.stack.pop().expect("Stack underflow for value");
                    match obj_val {
                        Value::Instance(instance) => {
                            instance.borrow_mut().properties.insert(prop.clone(), val.clone());
                            last_val = val;
                        }
                        _ => self.raise_error(&format!("Cannot set property '{}' on non-object value", prop)),
                    }
                    pc += 1;
                }
                OpCode::Add => {
                    let right = self.stack.pop().unwrap();
                    let left = self.stack.pop().unwrap();
                    match (left, right) {
                        (Value::Number(a), Value::Number(b)) => self.stack.push(Value::Number(a + b)),
                        (Value::String(a), Value::String(b)) => {
                            let mut res = String::with_capacity(a.len() + b.len());
                            res.push_str(&a);
                            res.push_str(&b);
                            self.stack.push(Value::String(Rc::<str>::from(res)));
                        }
                        (Value::String(a), b) => {
                            let mut res = String::from(a.as_ref());
                            res.push_str(&format_value(&b));
                            self.stack.push(Value::String(Rc::<str>::from(res)));
                        }
                        (a, Value::String(b)) => {
                            let mut res = format_value(&a);
                            res.push_str(&b);
                            self.stack.push(Value::String(Rc::<str>::from(res)));
                        }
                        _ => self.raise_error("Invalid operands for '+'"),
                    }
                    pc += 1;
                }
                OpCode::Subtract => {
                    let right = self.stack.pop().unwrap();
                    let left = self.stack.pop().unwrap();
                    match (left, right) {
                        (Value::Number(a), Value::Number(b)) => self.stack.push(Value::Number(a - b)),
                        _ => self.raise_error("Invalid operands for '-'"),
                    }
                    pc += 1;
                }
                OpCode::Multiply => {
                    let right = self.stack.pop().unwrap();
                    let left = self.stack.pop().unwrap();
                    match (left, right) {
                        (Value::Number(a), Value::Number(b)) => self.stack.push(Value::Number(a * b)),
                        _ => self.raise_error("Invalid operands for '*'"),
                    }
                    pc += 1;
                }
                OpCode::Divide => {
                    let right = self.stack.pop().unwrap();
                    let left = self.stack.pop().unwrap();
                    match (left, right) {
                        (Value::Number(a), Value::Number(b)) => {
                            if b == 0 {
                                self.raise_error("Division by zero");
                            }
                            self.stack.push(Value::Number(a / b));
                        }
                        _ => self.raise_error("Invalid operands for '/'"),
                    }
                    pc += 1;
                }
                OpCode::Equal => {
                    let right = self.stack.pop().unwrap();
                    let left = self.stack.pop().unwrap();
                    self.stack.push(Value::Number((left == right) as i64));
                    pc += 1;
                }
                OpCode::NotEqual => {
                    let right = self.stack.pop().unwrap();
                    let left = self.stack.pop().unwrap();
                    self.stack.push(Value::Number((left != right) as i64));
                    pc += 1;
                }
                OpCode::Greater => {
                    let right = self.stack.pop().unwrap();
                    let left = self.stack.pop().unwrap();
                    match (left, right) {
                        (Value::Number(a), Value::Number(b)) => self.stack.push(Value::Number((a > b) as i64)),
                        _ => self.raise_error("Invalid operands for '>'"),
                    }
                    pc += 1;
                }
                OpCode::GreaterEqual => {
                    let right = self.stack.pop().unwrap();
                    let left = self.stack.pop().unwrap();
                    match (left, right) {
                        (Value::Number(a), Value::Number(b)) => self.stack.push(Value::Number((a >= b) as i64)),
                        _ => self.raise_error("Invalid operands for '>='"),
                    }
                    pc += 1;
                }
                OpCode::Less => {
                    let right = self.stack.pop().unwrap();
                    let left = self.stack.pop().unwrap();
                    match (left, right) {
                        (Value::Number(a), Value::Number(b)) => self.stack.push(Value::Number((a < b) as i64)),
                        _ => self.raise_error("Invalid operands for '<'"),
                    }
                    pc += 1;
                }
                OpCode::LessEqual => {
                    let right = self.stack.pop().unwrap();
                    let left = self.stack.pop().unwrap();
                    match (left, right) {
                        (Value::Number(a), Value::Number(b)) => self.stack.push(Value::Number((a <= b) as i64)),
                        _ => self.raise_error("Invalid operands for '<='"),
                    }
                    pc += 1;
                }
                OpCode::Jump(target) => {
                    pc = *target;
                }
                OpCode::JumpIfFalse(target) => {
                    let cond = self.stack.pop().unwrap();
                    let is_truthy = match cond {
                        Value::Number(n) => n != 0,
                        Value::String(ref s) => !s.is_empty() && s.as_ref() != "0",
                        Value::Nil => false,
                        _ => true,
                    };
                    if !is_truthy {
                        pc = *target;
                    } else {
                        pc += 1;
                    }
                }
                OpCode::Loop(target) => {
                    pc = *target;
                }
                OpCode::Pop => {
                    if let Some(val) = self.stack.pop() {
                        last_val = val;
                    }
                    pc += 1;
                }
                OpCode::Return => {
                    let val = self.stack.pop().unwrap_or(Value::Nil);
                    self.shared.borrow_mut().call_depth -= 1;
                    return val;
                }
                OpCode::BuildList(count) => {
                    let mut elements = Vec::with_capacity(*count);
                    for _ in 0..*count {
                        elements.push(self.stack.pop().expect("Stack underflow in BuildList"));
                    }
                    elements.reverse();
                    self.stack.push(Value::List(Rc::new(RefCell::new(elements))));
                    pc += 1;
                }
                OpCode::LoadIndex => {
                    let index_val = self.stack.pop().expect("Stack underflow for index");
                    let list_val = self.stack.pop().expect("Stack underflow for list");

                    let idx = match index_val {
                        Value::Number(n) => n,
                        _ => self.raise_error("List index must be a number"),
                    };

                    match list_val {
                        Value::List(l) => {
                            let l_ref = l.borrow();
                            if idx < 0 || (idx as usize) >= l_ref.len() {
                                self.raise_error(&format!("List index {} out of bounds (len {})", idx, l_ref.len()));
                            }
                            self.stack.push(l_ref[idx as usize].clone());
                        }
                        Value::String(s) => {
                            let chars: Vec<char> = s.chars().collect();
                            if idx < 0 || (idx as usize) >= chars.len() {
                                self.raise_error(&format!("String index {} out of bounds (len {})", idx, chars.len()));
                            }
                            self.stack.push(Value::String(Rc::<str>::from(chars[idx as usize].to_string())));
                        }
                        _ => self.raise_error("Cannot index non-list/non-string value"),
                    }
                    pc += 1;
                }
                OpCode::StoreIndex => {
                    let val = self.stack.pop().expect("Stack underflow for stored value");
                    let index_val = self.stack.pop().expect("Stack underflow for index");
                    let list_val = self.stack.pop().expect("Stack underflow for list");

                    let idx = match index_val {
                        Value::Number(n) => n,
                        _ => self.raise_error("List index must be a number"),
                    };

                    match list_val {
                        Value::List(l) => {
                            let mut l_ref = l.borrow_mut();
                            if idx < 0 || (idx as usize) >= l_ref.len() {
                                self.raise_error(&format!("List index {} out of bounds (len {})", idx, l_ref.len()));
                            }
                            l_ref[idx as usize] = val.clone();
                            last_val = val;
                        }
                        _ => self.raise_error("Cannot assign index to non-list value"),
                    }
                    pc += 1;
                }
                OpCode::Instantiate { class_name, arg_count } => {
                    let mut args = Vec::with_capacity(*arg_count);
                    for _ in 0..*arg_count {
                        args.push(self.stack.pop().unwrap());
                    }
                    args.reverse();

                    let shared = self.shared.borrow();
                    let class_def = shared.classes.get(class_name)
                        .or_else(|| {
                            let simple_name = class_name.split('.').last().unwrap_or(class_name);
                            shared.classes.get(simple_name)
                        })
                        .cloned();
                    drop(shared);

                    let class_def = match class_def {
                        Some(c) => c,
                        None => self.raise_error(&format!("Undefined class '{}'", class_name)),
                    };

                    let instance = Rc::new(RefCell::new(ClassInstance {
                        class_name: class_name.clone(),
                        properties: HashMap::new(),
                    }));
                    let instance_val = Value::Instance(instance.clone());

                    if let Some(init_method) = class_def.methods.get("init") {
                        let mut sub_vm = self.spawn_child();
                        sub_vm.variables.insert(Rc::<str>::from("self"), instance_val.clone());
                        for (param, arg) in init_method.parameters.iter().zip(args) {
                            sub_vm.variables.insert(param.clone(), arg);
                        }
                        sub_vm.execute(&init_method.chunk);
                    }

                    self.stack.push(instance_val);
                    pc += 1;
                }
                OpCode::Call { namespace, function, arg_count } => {
                    let mut args = Vec::with_capacity(*arg_count);
                    for _ in 0..*arg_count {
                        args.push(self.stack.pop().unwrap());
                    }
                    args.reverse();

                    if let Some(Value::List(l)) = self.variables.get(namespace) {
                        let res = match function.as_ref() {
                            "len" | "length" => Value::Number(l.borrow().len() as i64),
                            "append" | "push" => {
                                if let Some(item) = args.first() {
                                    l.borrow_mut().push(item.clone());
                                }
                                Value::Nil
                            }
                            "pop" => l.borrow_mut().pop().unwrap_or(Value::Nil),
                            "clear" => {
                                l.borrow_mut().clear();
                                Value::Nil
                            }
                            "get" => {
                                let idx = args.first().and_then(|v| match v { Value::Number(n) => Some(*n), _ => None }).unwrap_or(0);
                                l.borrow().get(idx as usize).cloned().unwrap_or(Value::Nil)
                            }
                            other => self.raise_error(&format!("Unknown method '{}' on list", other)),
                        };
                        self.stack.push(res);
                        pc += 1;
                        continue;
                    }

                    if let Some(Value::Instance(instance)) = self.variables.get(namespace) {
                        let class_name = instance.borrow().class_name.clone();
                        let shared = self.shared.borrow();
                        let class_def = shared.classes.get(&class_name)
                            .or_else(|| {
                                let simple_name = class_name.split('.').last().unwrap_or(&class_name);
                                shared.classes.get(simple_name)
                            })
                            .cloned();
                        drop(shared);

                        let class_def = match class_def {
                            Some(c) => c,
                            None => self.raise_error(&format!("Class definition for '{}' not found", class_name)),
                        };
                        let method_def = match class_def.methods.get(function).cloned() {
                            Some(m) => m,
                            None => self.raise_error(&format!("Method '{}' not found on class '{}'", function, class_name)),
                        };

                        let mut sub_vm = self.spawn_child();
                        sub_vm.variables.insert(Rc::<str>::from("self"), Value::Instance(instance.clone()));
                        for (param, arg) in method_def.parameters.iter().zip(args) {
                            sub_vm.variables.insert(param.clone(), arg);
                        }
                        let res = sub_vm.execute(&method_def.chunk);
                        self.stack.push(res);
                        pc += 1;
                        continue;
                    }

                    // Check user-defined functions FIRST (before empty-namespace method calls)
                    // This handles bare function calls like start_game() which have empty namespace
                    let full_func_name = format!("{}.{}", namespace, function);
                    let shared = self.shared.borrow();
                    let func_info = shared.functions.get(full_func_name.as_str())
                        .or_else(|| shared.functions.get(function))
                        .cloned();
                    drop(shared);

                    if let Some((parameters, chunk)) = func_info {
                        let mut sub_vm = self.spawn_child();
                        for (param, arg) in parameters.iter().zip(args) {
                            sub_vm.variables.insert(param.clone(), arg);
                        }
                        let res = sub_vm.execute(&chunk);
                        self.stack.push(res);
                        pc += 1;
                        continue;
                    }

                    if namespace.is_empty() {
                        let obj_val = self.stack.pop().unwrap_or_else(|| {
                            self.raise_error(&format!("Cannot call '{}': not a defined function, and no object on stack", function));
                        });
                        match obj_val {
                            Value::Instance(instance) => {
                                let class_name = instance.borrow().class_name.clone();
                                let shared = self.shared.borrow();
                                let class_def = shared.classes.get(&class_name)
                                    .or_else(|| {
                                        let simple_name = class_name.split('.').last().unwrap_or(&class_name);
                                        shared.classes.get(simple_name)
                                    })
                                    .cloned();
                                drop(shared);

                                let class_def = match class_def {
                                    Some(c) => c,
                                    None => self.raise_error(&format!("Class definition for '{}' not found", class_name)),
                                };
                                let method_def = match class_def.methods.get(function).cloned() {
                                    Some(m) => m,
                                    None => self.raise_error(&format!("Method '{}' not found on class '{}'", function, class_name)),
                                };

                                let mut sub_vm = self.spawn_child();
                                sub_vm.variables.insert(Rc::<str>::from("self"), Value::Instance(instance.clone()));
                                for (param, arg) in method_def.parameters.iter().zip(args) {
                                    sub_vm.variables.insert(param.clone(), arg);
                                }
                                let res = sub_vm.execute(&method_def.chunk);
                                self.stack.push(res);
                                pc += 1;
                                continue;
                            }
                            Value::List(l) => {
                                let res = match function.as_ref() {
                                    "len" | "length" => Value::Number(l.borrow().len() as i64),
                                    "append" | "push" => {
                                        if let Some(item) = args.first() {
                                            l.borrow_mut().push(item.clone());
                                        }
                                        Value::Nil
                                    }
                                    "pop" => l.borrow_mut().pop().unwrap_or(Value::Nil),
                                    "clear" => {
                                        l.borrow_mut().clear();
                                        Value::Nil
                                    }
                                    "get" => {
                                        let idx = args.first().and_then(|v| match v { Value::Number(n) => Some(*n), _ => None }).unwrap_or(0);
                                        l.borrow().get(idx as usize).cloned().unwrap_or(Value::Nil)
                                    }
                                    other => self.raise_error(&format!("Unknown method '{}' on list", other)),
                                };
                                self.stack.push(res);
                                pc += 1;
                                continue;
                            }
                            _ => self.raise_error(&format!("Cannot call method '{}' on non-object value", function)),
                        }
                    }

                    let res = self.execute_builtin(namespace, function, args);
                    self.stack.push(res);
                    pc += 1;
                }
                OpCode::UserFuncDecl { name, parameters, chunk } => {
                    let mut shared = self.shared.borrow_mut();
                    shared.functions.insert(name.clone(), (parameters.clone(), chunk.clone()));
                    pc += 1;
                }
                OpCode::ClassDecl { name, methods } => {
                    let class_def = ClassDefinition {
                        name: name.clone(),
                        methods: methods.clone(),
                    };
                    let mut shared = self.shared.borrow_mut();
                    shared.classes.insert(name.clone(), class_def);
                    pc += 1;
                }
                OpCode::ImportNamespace { source, alias, is_namespace } => {
                    if *is_namespace {
                        self.shared.borrow_mut().imported.insert(alias.clone(), source.clone());
                        pc += 1;
                        continue;
                    }
                    let mut path_str = source.to_string();
                    if !fs::metadata(&path_str).is_ok() {
                        if fs::metadata(format!("{}.artha", path_str)).is_ok() {
                            path_str = format!("{}.artha", path_str);
                        } else if fs::metadata(format!("../{}", path_str)).is_ok() {
                            path_str = format!("../{}", path_str);
                        } else if fs::metadata(format!("../{}.artha", path_str)).is_ok() {
                            path_str = format!("../{}.artha", path_str);
                        }
                    }

                    let canonical_path = fs::canonicalize(&path_str)
                        .unwrap_or_else(|_| std::path::PathBuf::from(&path_str));

                    self.shared.borrow_mut().imported.insert(alias.clone(), source.clone());

                    let already_imported = self.shared.borrow().imported_files.contains(&canonical_path);

                    if !already_imported {
                        self.shared.borrow_mut().imported_files.insert(canonical_path);

                        let is_dynamic_lib = path_str.ends_with(".so") || path_str.ends_with(".dylib") || path_str.ends_with(".dll");
                        if !is_dynamic_lib && fs::metadata(&path_str).is_ok() {
                            let content = fs::read_to_string(&path_str)
                                .unwrap_or_else(|_| self.raise_error(&format!("Failed to import file '{}'", path_str)));
                            let tokens = lexer::lex(&content);
                            let program = parser::parse(&tokens);
                            let module_chunk = Compiler::compile_program(program);

                            let mut mod_vm = self.spawn_child();
                            mod_vm.current_file = path_str.clone();
                            mod_vm.execute(&module_chunk);

                            for (var_name, var_val) in mod_vm.variables {
                                let ns_var = format!("{}.{}", alias, var_name);
                                self.variables.insert(Rc::<str>::from(ns_var.as_str()), var_val.clone());
                                self.variables.insert(Rc::<str>::from(var_name.as_ref()), var_val);
                            }
                        }
                    }
                    pc += 1;
                }
            }
        }

        self.shared.borrow_mut().call_depth -= 1;
        self.stack.pop().unwrap_or(last_val)
    }

    fn execute_builtin(&mut self, namespace: &str, function: &str, args: Vec<Value>) -> Value {
        let imported_map = self.shared.borrow().imported.clone();
        let resolved_ns = match imported_map.get(namespace) {
            Some(source) => source.as_ref(),
            None => {
                if namespace == "a" || namespace == "arth" || namespace == "artha" || namespace == "s" || namespace == "sleep" || namespace == "fn" || namespace == "list" || namespace == "l" || namespace == "random" || namespace == "r" || namespace == "file" || namespace == "f" || namespace == "http" || namespace == "json" || namespace == "color" || namespace == "c" || namespace == "string" || namespace == "math" || namespace == "time" || namespace == "os" || namespace == "sqlite" || namespace == "sql" || namespace == "template" || namespace == "tpl" {
                    namespace
                } else {
                    self.raise_error(&format!("Namespace '{}' is not imported", namespace));
                }
            }
        };

        if resolved_ns == "list" || resolved_ns == "l" {
            match function {
                "new" => return Value::List(Rc::new(RefCell::new(Vec::new()))),
                "len" | "length" => {
                    let l_val = args.first().expect("Expected list argument");
                    if let Value::List(l) = l_val {
                        return Value::Number(l.borrow().len() as i64);
                    } else {
                        self.raise_error("Expected list for list.len");
                    }
                }
                "append" | "push" => {
                    let l_val = args.first().expect("Expected list argument");
                    let item = args.get(1).expect("Expected item argument");
                    if let Value::List(l) = l_val {
                        l.borrow_mut().push(item.clone());
                        return Value::Nil;
                    } else {
                        self.raise_error("Expected list for list.append");
                    }
                }
                "pop" => {
                    let l_val = args.first().expect("Expected list argument");
                    if let Value::List(l) = l_val {
                        return l.borrow_mut().pop().unwrap_or(Value::Nil);
                    } else {
                        self.raise_error("Expected list for list.pop");
                    }
                }
                "get" => {
                    let l_val = args.first().expect("Expected list argument");
                    let idx = args.get(1).and_then(|v| match v { Value::Number(n) => Some(*n), _ => None }).unwrap_or(0);
                    if let Value::List(l) = l_val {
                        return l.borrow().get(idx as usize).cloned().unwrap_or(Value::Nil);
                    } else {
                        self.raise_error("Expected list for list.get");
                    }
                }
                other => self.raise_error(&format!("Unknown list function: list.{}", other)),
            }
        }

        if resolved_ns == "string" {
            match function {
                "len" | "length" => {
                    let s_val = args.first().expect("Expected string argument");
                    let val_str = format_value(s_val);
                    return Value::Number(val_str.chars().count() as i64);
                }
                "lower" => {
                    let s_val = args.first().expect("Expected string argument");
                    let val_str = format_value(s_val);
                    return Value::String(Rc::<str>::from(val_str.to_lowercase()));
                }
                "upper" => {
                    let s_val = args.first().expect("Expected string argument");
                    let val_str = format_value(s_val);
                    return Value::String(Rc::<str>::from(val_str.to_uppercase()));
                }
                "trim" => {
                    let s_val = args.first().expect("Expected string argument");
                    let val_str = format_value(s_val);
                    return Value::String(Rc::<str>::from(val_str.trim().to_string()));
                }
                "split" => {
                    let s_val = args.first().expect("Expected string argument");
                    let sep_val = args.get(1).expect("Expected separator argument");
                    let val_str = format_value(s_val);
                    let sep_str = format_value(sep_val);
                    let parts: Vec<Value> = val_str.split(&sep_str).map(|s| Value::String(Rc::<str>::from(s))).collect();
                    return Value::List(Rc::new(RefCell::new(parts)));
                }
                "contains" => {
                    let s_val = args.first().expect("Expected string argument");
                    let sub_val = args.get(1).expect("Expected substring argument");
                    let val_str = format_value(s_val);
                    let sub_str = format_value(sub_val);
                    return Value::Number(if val_str.contains(&sub_str) { 1 } else { 0 });
                }
                "replace" => {
                    let s_val = args.first().expect("Expected string argument");
                    let old_val = args.get(1).expect("Expected old value argument");
                    let new_val = args.get(2).expect("Expected new value argument");
                    let val_str = format_value(s_val);
                    let old_str = format_value(old_val);
                    let new_str = format_value(new_val);
                    return Value::String(Rc::<str>::from(val_str.replace(&old_str, &new_str)));
                }
                other => self.raise_error(&format!("Unknown string function: {}", other)),
            }
        }

        if resolved_ns == "math" {
            match function {
                "abs" => {
                    let val = args.first().expect("Expected number argument");
                    match val {
                        Value::Number(n) => return Value::Number(n.abs()),
                        _ => self.raise_error("Expected number for math.abs"),
                    }
                }
                "min" => {
                    let val1 = args.first().expect("Expected first number argument");
                    let val2 = args.get(1).expect("Expected second number argument");
                    match (val1, val2) {
                        (Value::Number(n1), Value::Number(n2)) => return Value::Number((*n1).min(*n2)),
                        _ => self.raise_error("Expected numbers for math.min"),
                    }
                }
                "max" => {
                    let val1 = args.first().expect("Expected first number argument");
                    let val2 = args.get(1).expect("Expected second number argument");
                    match (val1, val2) {
                        (Value::Number(n1), Value::Number(n2)) => return Value::Number((*n1).max(*n2)),
                        _ => self.raise_error("Expected numbers for math.max"),
                    }
                }
                "pow" => {
                    let val1 = args.first().expect("Expected base number argument");
                    let val2 = args.get(1).expect("Expected exponent number argument");
                    match (val1, val2) {
                        (Value::Number(n1), Value::Number(n2)) => return Value::Number((*n1).pow(*n2 as u32)),
                        _ => self.raise_error("Expected numbers for math.pow"),
                    }
                }
                "sqrt" => {
                    let val = args.first().expect("Expected number argument");
                    match val {
                        Value::Number(n) => return Value::Number((*n as f64).sqrt() as i64),
                        _ => self.raise_error("Expected number for math.sqrt"),
                    }
                }
                other => self.raise_error(&format!("Unknown math function: {}", other)),
            }
        }

        if resolved_ns == "time" {
            match function {
                "now" => {
                    let start = std::time::SystemTime::now();
                    let since_the_epoch = start.duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or(std::time::Duration::from_secs(0));
                    return Value::Number(since_the_epoch.as_secs() as i64);
                }
                "sleep_ms" | "sleep" => {
                    let val = args.first().expect("Expected milliseconds argument");
                    let ms = match val {
                        Value::Number(n) => *n,
                        Value::String(s) => s.parse::<i64>().unwrap_or(0),
                        _ => 0,
                    };
                    thread::sleep(Duration::from_millis(ms as u64));
                    return Value::Nil;
                }
                "sleep_sec" => {
                    let val = args.first().expect("Expected seconds argument");
                    let sec = match val {
                        Value::Number(n) => *n,
                        Value::String(s) => s.parse::<i64>().unwrap_or(0),
                        _ => 0,
                    };
                    thread::sleep(Duration::from_secs(sec as u64));
                    return Value::Nil;
                }
                other => self.raise_error(&format!("Unknown time function: {}", other)),
            }
        }

        if resolved_ns == "os" {
            match function {
                "exit" => {
                    let code = args.first().map(|v| match v {
                        Value::Number(n) => *n,
                        _ => 0,
                    }).unwrap_or(0);
                    std::process::exit(code as i32);
                }
                "env" => {
                    let val = args.first().expect("Expected env variable name argument");
                    let name = format_value(val);
                    let env_val = std::env::var(&name).unwrap_or_default();
                    return Value::String(Rc::<str>::from(env_val));
                }
                "args" => {
                    let rust_args: Vec<Value> = std::env::args().map(|s| Value::String(Rc::<str>::from(s))).collect();
                    return Value::List(Rc::new(RefCell::new(rust_args)));
                }
                "clear" => {
                    print!("\x1B[2J\x1B[1;1H");
                    let _ = io::stdout().flush();
                    return Value::String(Rc::<str>::from(""));
                }
                other => self.raise_error(&format!("Unknown os function: {}", other)),
            }
        }

        if resolved_ns == "color" || resolved_ns == "c" {
            let ansi_code = match function {
                "red" => "\x1b[31m",
                "green" => "\x1b[32m",
                "yellow" => "\x1b[33m",
                "blue" => "\x1b[34m",
                "magenta" => "\x1b[35m",
                "cyan" => "\x1b[36m",
                "white" => "\x1b[37m",
                "black" => "\x1b[30m",
                "bold" => "\x1b[1m",
                "reset" => "\x1b[0m",
                other => self.raise_error(&format!("Unknown color function: {}", other)),
            };

            if let Some(arg) = args.first() {
                let val_str = format_value(arg);
                return Value::String(Rc::<str>::from(format!("{}{}\x1b[0m", ansi_code, val_str)));
            } else {
                return Value::String(Rc::<str>::from(ansi_code));
            }
        }

        if resolved_ns == "s" || resolved_ns == "sleep" {
            let amount = args.first().map(|v| match v {
                Value::Number(n) => *n,
                Value::String(s) => s.parse::<i64>().unwrap_or(0),
                _ => 0,
            }).unwrap_or(0);

            match function {
                "sec" | "seconds" => thread::sleep(Duration::from_secs(amount as u64)),
                "ms" | "millis" => thread::sleep(Duration::from_millis(amount as u64)),
                other => self.raise_error(&format!("Unknown sleep function: s.{}", other)),
            }
            return Value::String(Rc::<str>::from(""));
        }

        if resolved_ns == "file" || resolved_ns == "f" {
            match function {
                "read" => {
                    let path = match args.first().expect("Expected path") {
                        Value::String(s) => s.as_ref(),
                        _ => self.raise_error("Expected string for path"),
                    };
                    let content = std::fs::read_to_string(path).unwrap_or_else(|_| self.raise_error(&format!("Failed to read file: {}", path)));
                    return Value::String(Rc::<str>::from(content));
                }
                "write" => {
                    let path = match args.first().expect("Expected path") {
                        Value::String(s) => s.as_ref(),
                        _ => self.raise_error("Expected string for path"),
                    };
                    let content = match args.get(1).expect("Expected content") {
                        Value::String(s) => s.to_string(),
                        Value::Number(n) => n.to_string(),
                        Value::Response { body, .. } => body.to_string(),
                        _ => self.raise_error("Unsupported content type for file writing"),
                    };
                    std::fs::write(path, content).unwrap_or_else(|_| self.raise_error(&format!("Failed to write file: {}", path)));
                    return Value::String(Rc::<str>::from(""));
                }
                other => self.raise_error(&format!("Unknown file function: {}", other)),
            }
        }

        if resolved_ns == "random" || resolved_ns == "r" {
            match function {
                "int" => {
                    let to_i64 = |v: &Value, default: i64| match v {
                        Value::Number(n) => *n,
                        Value::String(s) => s.parse::<i64>().unwrap_or(default),
                        _ => default,
                    };
                    let min = args.first().map(|v| to_i64(v, 1)).unwrap_or(1);
                    let max = args.get(1).map(|v| to_i64(v, 100)).unwrap_or(100);
                    let mut rng = rand::rng();
                    return Value::Number(rng.random_range(min..=max));
                }
                "choice" => {
                    if args.is_empty() {
                        self.raise_error("Expected arguments for choice");
                    }
                    let mut rng = rand::rng();
                    let idx = rng.random_range(0..args.len());
                    return args[idx].clone();
                }
                other => self.raise_error(&format!("Unknown random function: {}", other)),
            }
        }

        if resolved_ns == "http" {
            let config = ureq::Agent::config_builder()
                .http_status_as_error(false)
                .build();
            let agent: ureq::Agent = config.into();

            match function {
                "get" => {
                    let url = match args.first().expect("Expected URL") {
                        Value::String(s) => s.as_ref(),
                        _ => self.raise_error("Expected string for URL"),
                    };
                    match agent.get(url).call() {
                        Ok(mut resp) => {
                            let status = resp.status().as_u16() as i64;
                            let body = resp.body_mut().read_to_string().unwrap_or_default();
                            return Value::Response { body: Rc::<str>::from(body), status };
                        }
                        Err(e) => self.raise_error(&format!("HTTP GET request failed: {}", e)),
                    }
                }
                "post" => {
                    let url = match args.first().expect("Expected URL") {
                        Value::String(s) => s.as_ref(),
                        _ => self.raise_error("Expected string for URL"),
                    };
                    let body = match args.get(1).expect("Expected body") {
                        Value::String(s) => s.to_string(),
                        Value::Number(n) => n.to_string(),
                        _ => self.raise_error("Expected string or number for body"),
                    };
                    match agent.post(url).send(body) {
                        Ok(mut resp) => {
                            let status = resp.status().as_u16() as i64;
                            let body = resp.body_mut().read_to_string().unwrap_or_default();
                            return Value::Response { body: Rc::<str>::from(body), status };
                        }
                        Err(e) => self.raise_error(&format!("HTTP POST request failed: {}", e)),
                    }
                }
                "put" => {
                    let url = match args.first().expect("Expected URL") {
                        Value::String(s) => s.as_ref(),
                        _ => self.raise_error("Expected string for URL"),
                    };
                    let body = match args.get(1).expect("Expected body") {
                        Value::String(s) => s.to_string(),
                        Value::Number(n) => n.to_string(),
                        _ => self.raise_error("Expected string or number for body"),
                    };
                    match agent.put(url).send(body) {
                        Ok(mut resp) => {
                            let status = resp.status().as_u16() as i64;
                            let body = resp.body_mut().read_to_string().unwrap_or_default();
                            return Value::Response { body: Rc::<str>::from(body), status };
                        }
                        Err(e) => self.raise_error(&format!("HTTP PUT request failed: {}", e)),
                    }
                }
                "delete" => {
                    let url = match args.first().expect("Expected URL") {
                        Value::String(s) => s.as_ref(),
                        _ => self.raise_error("Expected string for URL"),
                    };
                    match agent.delete(url).call() {
                        Ok(mut resp) => {
                            let status = resp.status().as_u16() as i64;
                            let body = resp.body_mut().read_to_string().unwrap_or_default();
                            return Value::Response { body: Rc::<str>::from(body), status };
                        }
                        Err(e) => self.raise_error(&format!("HTTP DELETE request failed: {}", e)),
                    }
                }
                other => self.raise_error(&format!("Unknown http function: {}", other)),
            }
        }

        if resolved_ns == "json" {
            match function {
                "parse" => {
                    let json_str = match args.first().expect("Expected json string") {
                        Value::String(s) => s.as_ref(),
                        _ => self.raise_error("Expected string for json.parse"),
                    };
                    let jv: serde_json::Value = serde_json::from_str(json_str).unwrap_or_else(|_| self.raise_error("Failed to parse JSON string"));
                    return json_value_to_value(jv);
                }
                other => self.raise_error(&format!("Unknown json function: {}", other)),
            }
        }

        if resolved_ns == "sqlite" || resolved_ns == "sql" {
            match function {
                "execute" | "exec" => {
                    let db_path = match args.first().expect("Expected db_path") {
                        Value::String(s) => s.as_ref(),
                        _ => self.raise_error("Expected string for db_path"),
                    };
                    let sql = match args.get(1).expect("Expected sql query") {
                        Value::String(s) => s.as_ref(),
                        _ => self.raise_error("Expected string for sql query"),
                    };
                    let conn = rusqlite::Connection::open(db_path).unwrap_or_else(|e| self.raise_error(&format!("SQLite connection error: {}", e)));
                    let count = conn.execute(sql, []).unwrap_or_else(|e| self.raise_error(&format!("SQLite execute error: {}", e)));
                    return Value::Number(count as i64);
                }
                "query" => {
                    let db_path = match args.first().expect("Expected db_path") {
                        Value::String(s) => s.as_ref(),
                        _ => self.raise_error("Expected string for db_path"),
                    };
                    let sql = match args.get(1).expect("Expected sql query") {
                        Value::String(s) => s.as_ref(),
                        _ => self.raise_error("Expected string for sql query"),
                    };
                    let conn = rusqlite::Connection::open(db_path).unwrap_or_else(|e| self.raise_error(&format!("SQLite connection error: {}", e)));
                    let mut stmt = conn.prepare(sql).unwrap_or_else(|e| self.raise_error(&format!("SQLite query prepare error: {}", e)));
                    let column_names: Vec<String> = stmt.column_names().iter().map(|s| s.to_string()).collect();
                    let rows = stmt.query_map([], |row| {
                        let mut map = serde_json::Map::new();
                        for (idx, col_name) in column_names.iter().enumerate() {
                            let val: rusqlite::types::Value = row.get(idx)?;
                            let jval = match val {
                                rusqlite::types::Value::Null => serde_json::Value::Null,
                                rusqlite::types::Value::Integer(i) => serde_json::Value::Number(i.into()),
                                rusqlite::types::Value::Real(f) => serde_json::Number::from_f64(f).map(serde_json::Value::Number).unwrap_or(serde_json::Value::Null),
                                rusqlite::types::Value::Text(t) => serde_json::Value::String(t),
                                rusqlite::types::Value::Blob(b) => serde_json::Value::String(format!("<blob {}b>", b.len())),
                            };
                            map.insert(col_name.clone(), jval);
                        }
                        Ok(serde_json::Value::Object(map))
                    }).unwrap_or_else(|e| self.raise_error(&format!("SQLite query map error: {}", e)));
                    
                    let mut res_list = Vec::new();
                    for r in rows {
                        if let Ok(v) = r {
                            res_list.push(v);
                        }
                    }
                    let res_str = serde_json::to_string(&serde_json::Value::Array(res_list)).unwrap_or_else(|_| "[]".to_string());
                    let jv: serde_json::Value = serde_json::from_str(&res_str).unwrap_or(serde_json::Value::Array(vec![]));
                    return json_value_to_value(jv);
                }
                other => self.raise_error(&format!("Unknown sqlite function: {}", other)),
            }
        }

        if resolved_ns == "template" || resolved_ns == "tpl" {
            match function {
                "render" => {
                    let template_str = match args.first().expect("Expected template string") {
                        Value::String(s) => s.to_string(),
                        _ => self.raise_error("Expected string for template.render"),
                    };
                    let data_val = args.get(1).cloned().unwrap_or(Value::Nil);
                    let json_data = value_to_json_value(data_val);

                    let mut rendered = template_str;
                    if let serde_json::Value::Object(map) = json_data {
                        for (k, v) in map {
                            let placeholder = format!("{{{{ {} }}}}", k);
                            let alt_placeholder = format!("{{{{{}}}}}", k);
                            let val_str = match v {
                                serde_json::Value::String(s) => s,
                                _ => v.to_string(),
                            };
                            rendered = rendered.replace(&placeholder, &val_str);
                            rendered = rendered.replace(&alt_placeholder, &val_str);
                        }
                    }
                    return Value::String(Rc::<str>::from(rendered));
                }
                "render_file" => {
                    let file_path = match args.first().expect("Expected file path") {
                        Value::String(s) => s.as_ref(),
                        _ => self.raise_error("Expected string for template.render_file"),
                    };
                    let content = std::fs::read_to_string(file_path).unwrap_or_else(|e| self.raise_error(&format!("Template file error: {}", e)));
                    let data_val = args.get(1).cloned().unwrap_or(Value::Nil);
                    let json_data = value_to_json_value(data_val);

                    let mut rendered = content;
                    if let serde_json::Value::Object(map) = json_data {
                        for (k, v) in map {
                            let placeholder = format!("{{{{ {} }}}}", k);
                            let alt_placeholder = format!("{{{{{}}}}}", k);
                            let val_str = match v {
                                serde_json::Value::String(s) => s,
                                _ => v.to_string(),
                            };
                            rendered = rendered.replace(&placeholder, &val_str);
                            rendered = rendered.replace(&alt_placeholder, &val_str);
                        }
                    }
                    return Value::String(Rc::<str>::from(rendered));
                }
                other => self.raise_error(&format!("Unknown template function: {}", other)),
            }
        }


        if resolved_ns != "arth" && resolved_ns != "a" && resolved_ns != "artha" {
            return unsafe { call_dynamic_lib(resolved_ns, function, args) };
        }

        match function {
            "torsu" | "t" => {
                if !args.is_empty() {
                    let mut args_iter = args.into_iter();
                    let first_val = args_iter.next().unwrap();
                    let t_str = match first_val {
                        Value::String(template) if template.contains("{}") => {
                            let mut res = template.to_string();
                            for arg in args_iter {
                                let val_str = format_value(&arg);
                                res = res.replacen("{}", &val_str, 1);
                            }
                            res
                        }
                        other => {
                            let mut res = format_value(&other);
                            for arg in args_iter {
                                res.push_str(" ");
                                res.push_str(&format_value(&arg));
                            }
                            res
                        }
                    };
                    println!("{}", t_str);
                    self.shared.borrow_mut().logs.push(t_str);
                }
                Value::String(Rc::<str>::from(""))
            }
            "get_logs" | "gl" => {
                let mut shared = self.shared.borrow_mut();
                let logs_vec: Vec<Value> = shared.logs.drain(..).map(|s| Value::String(Rc::<str>::from(s))).collect();
                Value::List(Rc::new(RefCell::new(logs_vec)))
            }
            "input" | "i" => {
                if let Some(prompt) = args.first() {
                    match prompt {
                        Value::String(s) => print!("{} ", s),
                        Value::Number(n) => print!("{} ", n),
                        _ => {}
                    }
                    io::stdout().flush().expect("Failed to flush stdout");
                }
                let mut line = String::new();
                io::stdin().read_line(&mut line).expect("Failed to read input");
                Value::String(Rc::<str>::from(line.trim()))
            }
            "random" | "r" => {
                let to_i64 = |v: &Value, default: i64| match v {
                    Value::Number(n) => *n,
                    Value::String(s) => s.parse::<i64>().unwrap_or(default),
                    _ => default,
                };
                let min = args.first().map(|v| to_i64(v, 1)).unwrap_or(1);
                let max = args.get(1).map(|v| to_i64(v, 100)).unwrap_or(100);
                let mut rng = rand::rng();
                Value::Number(rng.random_range(min..=max))
            }
            "clear" | "c" => {
                print!("\x1B[2J\x1B[1;1H");
                let _ = io::stdout().flush();
                Value::String(Rc::<str>::from(""))
            }
            other => self.raise_error(&format!("Unknown function '{}.{}'", namespace, other)),
        }
    }
}

pub fn interpret(program: Program) {
    let chunk = Compiler::compile_program(program);
    let mut vm = VM::default();
    vm.execute(&chunk);
}

pub fn interpret_file(program: Program, file_name: &str) {
    let chunk = Compiler::compile_program(program);
    let mut vm = VM::default();
    vm.current_file = file_name.to_string();
    if let Ok(canonical_path) = fs::canonicalize(file_name) {
        vm.shared.borrow_mut().imported_files.insert(canonical_path);
    }
    vm.execute(&chunk);
}
