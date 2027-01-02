//! Recursive-descent parser for native AGILANG bootstrap syntax.
use agilang_ast::*;
use agilang_diagnostics::Diagnostic;
use agilang_lexer::{Token, TokenKind};
use agilang_source::Span;

pub fn parse(tokens: &[Token]) -> Result<Program, Vec<Diagnostic>> {
    Parser {
        tokens,
        cursor: 0,
        errors: vec![],
        file: tokens.first().map(|t| t.span.file).unwrap_or(0),
        half_shift: false,
        after: vec![],
        yields: false,
        count: 0,
    }
    .program()
}
mod classes;
mod sugar;

/// Turns the function into one that starts its body as a task and returns a
/// `Future` at once.
fn asynchronous(mut function: Function) -> Function {
    let span = function.span;
    let result = function.return_type.take();
    let (starter, future, inner) = match result {
        Some(ty) if ty.name != "void" => ("async_start", format!("Future<{}>", ty.name), ty.name),
        _ => ("async_start_void", "Future<bool>".into(), "void".into()),
    };
    let body = Function {
        name: String::new(),
        type_params: vec![],
        params: vec![],
        return_type: Some(TypeRef { name: inner, span }),
        body: std::mem::take(&mut function.body),
        span,
    };
    function.return_type = Some(TypeRef { name: future, span });
    function.body = vec![Stmt::Return {
        value: Some(Expr::Call {
            callee: Box::new(Expr::Identifier(starter.into(), span)),
            args: vec![Expr::Lambda(Box::new(body))],
            span,
        }),
        span,
    }];
    function
}

/// An expression inside `f"..."`. Errors in it are reported at the text.
fn inner_expression(text: &str, span: Span) -> Option<Expr> {
    let source = agilang_source::SourceFile::new("text", text);
    let mut tokens = agilang_lexer::lex(&source).ok()?;
    tokens.iter_mut().for_each(|t| t.span = span);
    let mut parser = Parser {
        tokens: &tokens,
        cursor: 0,
        errors: vec![],
        file: span.file,
        half_shift: false,
        after: vec![],
        yields: false,
        count: 0,
    };
    let value = parser.expression()?;
    parser.skip_newlines();
    (parser.at(&TokenKind::Eof) && parser.errors.is_empty()).then_some(value)
}

struct Parser<'a> {
    tokens: &'a [Token],
    cursor: usize,
    errors: Vec<Diagnostic>,
    file: agilang_source::FileId,
    /// The first half of a `>>` token has closed a type argument.
    half_shift: bool,
    /// Statements that follow the one being read.
    after: Vec<Stmt>,
    /// The function being read contains `yield`.
    yields: bool,
    count: usize,
}
impl<'a> Parser<'a> {
    fn span(&self, start: usize, end: usize) -> Span {
        Span::new(start, end).in_file(self.file)
    }
    fn program(mut self) -> Result<Program, Vec<Diagnostic>> {
        let mut module_name = None;
        let mut imports = vec![];
        let mut structs = vec![];
        let mut enums = vec![];
        let mut aliases = vec![];
        let mut functions = vec![];
        let mut classes = vec![];
        let mut globals = vec![];
        let mut externs = vec![];
        self.skip_newlines();
        while !self.at(&TokenKind::Eof) {
            match self.item() {
                Some(Item::Module(module_decl)) => {
                    if module_name.is_some() {
                        self.errors.push(Diagnostic::error(
                            "E157",
                            "duplicate module declaration",
                            module_decl.span,
                        ));
                    } else {
                        module_name = Some(module_decl);
                    }
                }
                Some(Item::Import(import_decl)) => imports.push(import_decl),
                Some(Item::Struct(struct_decl)) => structs.push(struct_decl),
                Some(Item::Enum(enum_decl)) => enums.push(enum_decl),
                Some(Item::Alias(alias_decl)) => aliases.push(alias_decl),
                Some(Item::Functions(mut parsed)) => functions.append(&mut parsed),
                Some(Item::Class(class)) => classes.push(class),
                Some(Item::Global(global)) => globals.push(global),
                Some(Item::Extern(function)) => externs.push(function),
                Some(Item::Data(data)) => {
                    sugar::lower_enum(data, &mut structs, &mut functions);
                }
                None => self.synchronize(),
            }
            self.skip_newlines();
        }
        classes::lower(classes, &mut structs, &mut functions, &mut self.errors);
        sugar::lift_defaults(&mut functions, &mut self.errors);
        if self.errors.is_empty() {
            Ok(Program {
                module_name,
                imports,
                structs,
                enums,
                aliases,
                globals,
                externs,
                functions,
            })
        } else {
            Err(self.errors)
        }
    }
    fn item(&mut self) -> Option<Item> {
        if self.at(&TokenKind::Module) {
            return self.module_item();
        }
        if self.at(&TokenKind::Import) || self.at(&TokenKind::Use) {
            return self.import_item();
        }
        if self.at(&TokenKind::Struct) {
            return self.struct_item();
        }
        if self.at(&TokenKind::Enum) {
            return self.enum_item();
        }
        if self.at(&TokenKind::Type) {
            return self.type_alias_item();
        }
        if self.at(&TokenKind::Class) {
            return self.class_item().map(Item::Class);
        }
        if self.at(&TokenKind::Let) || self.at(&TokenKind::Const) {
            return self.statement().map(Item::Global);
        }
        if let Some(next) = self.peek(1) {
            let named = matches!(next, TokenKind::Identifier(_));
            if self.at_word("interface") && named {
                return self.interface_item();
            }
            if self.at_word("union") && named {
                return self.struct_item();
            }
            if self.at_word("extern") && matches!(next, TokenKind::Fn | TokenKind::String(_)) {
                return self.extern_item();
            }
        }
        if self.at_word("async") && self.peek(1) == Some(&TokenKind::Fn) {
            self.advance();
            return self
                .function()
                .map(|f| Item::Functions(vec![asynchronous(f)]));
        }
        self.function().map(|f| Item::Functions(vec![f]))
    }
    fn module_item(&mut self) -> Option<Item> {
        let start = self
            .expect(&TokenKind::Module, "E158", "expected `module`")?
            .span
            .start;
        let (path, end) = self.module_path("expected module path")?;
        self.line_end();
        Some(Item::Module(ModuleDecl {
            path,
            span: self.span(start, end),
        }))
    }
    fn import_item(&mut self) -> Option<Item> {
        let start = self.advance().span.start;
        let (path, end) = self.module_path("expected import path")?;
        self.line_end();
        Some(Item::Import(ImportDecl {
            path,
            span: self.span(start, end),
        }))
    }
    fn struct_item(&mut self) -> Option<Item> {
        let kind = match self.at(&TokenKind::Struct) {
            true => StructKind::Plain,
            false => StructKind::Union,
        };
        let start = self.advance().span.start;
        let (name, _) = self.identifier("expected struct name")?;
        let type_params = self.type_params()?;
        self.expect(&TokenKind::Colon, "E160", "expected `:`")?;
        self.expect(&TokenKind::Newline, "E161", "expected newline")?;
        self.expect(&TokenKind::Indent, "E162", "expected indented struct body")?;
        let mut fields = vec![];
        while !self.at(&TokenKind::Dedent) && !self.at(&TokenKind::Eof) {
            if self.eat(&TokenKind::Newline).is_some() {
                continue;
            }
            let (field_name, field_span) = self.identifier("expected field name")?;
            self.expect(&TokenKind::Colon, "E163", "expected `:` after field name")?;
            let ty = self.type_ref()?;
            let mut count = 0;
            if self.eat(&TokenKind::LBracket).is_some() {
                let at = self.current().span;
                if let TokenKind::Integer(size) = self.advance().kind {
                    count = size;
                }
                if !(1..=1 << 30).contains(&count) {
                    self.errors.push(Diagnostic::error(
                        "E195",
                        "the size of the array is a number above 0",
                        at,
                    ));
                }
                self.expect(&TokenKind::RBracket, "E123", "expected `]`")?;
            }
            self.line_end();
            fields.push(StructField {
                name: field_name,
                ty,
                count,
                span: field_span,
            });
        }
        let end = self
            .expect(&TokenKind::Dedent, "E164", "expected end of struct body")
            .map(|t| t.span.end)
            .unwrap_or(start);
        Some(Item::Struct(StructDecl {
            name,
            type_params,
            fields,
            kind,
            span: self.span(start, end),
        }))
    }
    fn type_alias_item(&mut self) -> Option<Item> {
        let start = self
            .expect(&TokenKind::Type, "E179", "expected `type`")?
            .span
            .start;
        let (name, _) = self.identifier("expected alias name")?;
        self.expect(&TokenKind::Equal, "E180", "expected `=` after alias name")?;
        let target = self.type_ref()?;
        let end = target.span.end;
        self.line_end();
        Some(Item::Alias(TypeAliasDecl {
            name,
            target,
            span: self.span(start, end),
        }))
    }
    fn class_item(&mut self) -> Option<classes::Class> {
        self.expect(&TokenKind::Class, "E128", "expected `class`")?;
        let (class_name, class_span) = self.identifier("expected class name")?;
        let type_params = self.type_params()?;
        let base = if self.eat(&TokenKind::Extends).is_some() {
            let base = self.type_ref()?;
            Some((base.name, base.span))
        } else {
            None
        };
        let mut implements = vec![];
        if self.at_word("implements") {
            self.advance();
            loop {
                implements.push(self.type_ref()?);
                if self.eat(&TokenKind::Comma).is_none() {
                    break;
                }
            }
        }
        self.expect(&TokenKind::Colon, "E129", "expected `:`")?;
        self.expect(&TokenKind::Newline, "E130", "expected newline")?;
        self.expect(&TokenKind::Indent, "E131", "expected indented class body")?;
        let mut fields = vec![];
        let mut methods = vec![];
        let mut other_lines = vec![];
        while !self.at(&TokenKind::Dedent) && !self.at(&TokenKind::Eof) {
            if self.eat(&TokenKind::Newline).is_some() {
                continue;
            }
            if self.at(&TokenKind::Let) || self.at(&TokenKind::Const) {
                self.skip_until_newline();
                self.eat(&TokenKind::Newline);
                continue;
            }
            let is_async = self.at_word("async") && self.peek(1) == Some(&TokenKind::Fn);
            // `static fn` belongs to the class, not to an object.
            let is_static = self.at_word("static") && self.peek(1) == Some(&TokenKind::Fn);
            if is_async || is_static {
                self.advance();
            }
            if self.at(&TokenKind::Fn) {
                let function = match is_static {
                    true => self.function(),
                    false => self.class_function(&class_name, class_span),
                };
                if let Some(function) = function {
                    methods.push(if is_async {
                        asynchronous(function)
                    } else {
                        function
                    });
                } else {
                    self.synchronize_line();
                }
                continue;
            }
            if let Some(field) = self.class_field() {
                fields.push(field);
            } else {
                other_lines.push(self.current().span);
                self.synchronize_line();
            }
        }
        self.expect(&TokenKind::Dedent, "E132", "expected end of class body")?;
        Some(classes::Class {
            name: class_name,
            type_params,
            base,
            implements,
            fields,
            methods,
            other_lines,
            span: class_span,
        })
    }
    /// `name: type` or `name: type = default`. Framework classes contain other
    /// lines, which are skipped, so nothing is reported here.
    fn class_field(&mut self) -> Option<classes::ClassField> {
        let start = self.cursor;
        let reported = self.errors.len();
        let field = self.class_field_line();
        if field.is_none() {
            self.cursor = start;
            self.errors.truncate(reported);
        }
        field
    }
    fn class_field_line(&mut self) -> Option<classes::ClassField> {
        let (name, span) = self.identifier("expected field name")?;
        self.eat(&TokenKind::Colon)?;
        let ty = self.type_ref()?;
        let default = if self.eat(&TokenKind::Equal).is_some() {
            Some(self.expression()?)
        } else {
            None
        };
        self.eat(&TokenKind::Newline)?;
        Some(classes::ClassField {
            field: StructField {
                name,
                ty,
                count: 0,
                span,
            },
            default,
        })
    }
    fn function(&mut self) -> Option<Function> {
        self.function_with_implicit_self(None)
    }
    fn class_function(&mut self, class_name: &str, class_span: Span) -> Option<Function> {
        self.function_with_implicit_self(Some((class_name.to_string(), class_span)))
    }
    fn function_with_implicit_self(
        &mut self,
        implicit_self: Option<(String, Span)>,
    ) -> Option<Function> {
        let start = self
            .expect(&TokenKind::Fn, "E100", "expected `fn`")?
            .span
            .start;
        let (name, _) = self.identifier("expected function name")?;
        let type_params = self.type_params()?;
        self.expect(&TokenKind::LParen, "E101", "expected `(`")?;
        let mut params = vec![];
        if let Some((class_name, class_span)) = implicit_self.clone() {
            let own = sugar::ty(class_name, class_span);
            params.push(Parameter::new("self", Some(own), class_span));
        }
        self.parameters(&mut params)?;
        // Methods may name `self` or leave it out.
        if implicit_self.is_some() && params.get(1).is_some_and(|p: &Parameter| p.name == "self") {
            params.remove(1);
        }
        let return_type = if self.eat(&TokenKind::Arrow).is_some() {
            Some(self.type_ref()?)
        } else {
            None
        };
        self.expect(&TokenKind::Colon, "E103", "expected `:`")?;
        self.expect(&TokenKind::Newline, "E104", "expected newline")?;
        // Blank and comment-only lines precede the first statement’s indentation.
        self.skip_newlines();
        self.expect(
            &TokenKind::Indent,
            "E105",
            "expected indented function body",
        )?;
        let mut body = vec![];
        let outer = std::mem::take(&mut self.yields);
        while !self.at(&TokenKind::Dedent) && !self.at(&TokenKind::Eof) {
            if self.eat(&TokenKind::Newline).is_some() {
                continue;
            }
            if let Some(s) = self.statement() {
                body.push(s);
                body.append(&mut self.after);
            } else {
                self.synchronize_line();
            }
        }
        let end = self
            .expect(&TokenKind::Dedent, "E106", "expected end of function body")
            .map(|t| t.span.end)
            .unwrap_or(start);
        let function = Function {
            name,
            type_params,
            params,
            return_type,
            body,
            span: self.span(start, end),
        };
        Some(match std::mem::replace(&mut self.yields, outer) {
            true => sugar::generator(function, &mut self.errors),
            false => function,
        })
    }
    /// `<T, U>` after the name of a class, struct or function.
    fn type_params(&mut self) -> Option<Vec<String>> {
        let mut params = vec![];
        if self.eat(&TokenKind::Less).is_some() {
            loop {
                params.push(self.identifier("expected type parameter")?.0);
                if self.eat(&TokenKind::Comma).is_none() {
                    break;
                }
            }
            self.expect(&TokenKind::Greater, "E109", "expected `>`")?;
        }
        Some(params)
    }
    /// Words such as `try` stay usable as names, so they are not tokens.
    fn at_word(&self, word: &str) -> bool {
        matches!(&self.current().kind, TokenKind::Identifier(name) if name == word)
    }
    fn peek(&self, ahead: usize) -> Option<&TokenKind> {
        self.tokens.get(self.cursor + ahead).map(|t| &t.kind)
    }
    /// `:` and the indented lines after it.
    fn block(&mut self) -> Option<Vec<Stmt>> {
        self.expect(&TokenKind::Colon, "E134", "expected `:`")?;
        self.expect(&TokenKind::Newline, "E135", "expected newline")?;
        self.skip_newlines();
        self.expect(&TokenKind::Indent, "E136", "expected indented lines")?;
        self.block_statements()
    }
    fn try_statement(&mut self) -> Option<Stmt> {
        let start = self.advance().span;
        let body = self.block()?;
        let mut catch = None;
        self.skip_newlines();
        if self.at_word("catch") {
            self.advance();
            let name = if self.at(&TokenKind::Colon) {
                None
            } else {
                Some(self.identifier("expected a name for the error")?.0)
            };
            catch = Some((name, self.block()?));
            self.skip_newlines();
        }
        let mut finally = vec![];
        if self.at_word("finally") && self.peek(1) == Some(&TokenKind::Colon) {
            self.advance();
            finally = self.block()?;
        } else if catch.is_none() {
            self.errors.push(Diagnostic::error(
                "E187",
                "`try` needs `catch` or `finally`",
                start,
            ));
        }
        Some(Stmt::Try {
            body,
            catch,
            finally,
            span: start,
        })
    }
    /// `fn(x) => x + 1`, after `fn`.
    fn lambda(&mut self, start: Span) -> Option<Expr> {
        self.expect(&TokenKind::LParen, "E101", "expected `(`")?;
        let mut params = vec![];
        self.parameters(&mut params)?;
        // Without a type, the result has the type of the expression.
        let return_type = if self.eat(&TokenKind::Arrow).is_some() {
            self.type_ref()?
        } else {
            TypeRef {
                name: "?".into(),
                span: start,
            }
        };
        self.expect(&TokenKind::FatArrow, "E188", "expected `=>`")?;
        let value = self.expression()?;
        let span = start.join(value.span());
        Some(Expr::Lambda(Box::new(Function {
            name: String::new(),
            type_params: vec![],
            params,
            return_type: Some(return_type),
            body: vec![Stmt::Return {
                value: Some(value),
                span,
            }],
            span,
        })))
    }
    /// The text of `f"..."`: joins the plain parts and the `{...}` values.
    fn formatted_text(&mut self, text: &str, span: Span) -> Option<Expr> {
        let mut parts: Vec<Expr> = vec![];
        let mut plain = String::new();
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '{' | '}' if chars.peek() == Some(&c) => {
                    chars.next();
                    plain.push(c);
                }
                '{' => {
                    let mut inner = String::new();
                    let mut depth = 1;
                    for c in chars.by_ref() {
                        match c {
                            '{' => depth += 1,
                            '}' => depth -= 1,
                            _ => {}
                        }
                        if depth == 0 {
                            break;
                        }
                        inner.push(c);
                    }
                    let value = inner_expression(&inner, span).filter(|_| depth == 0);
                    let Some(value) = value else {
                        self.errors.push(Diagnostic::error(
                            "E189",
                            format!("cannot read `{{{inner}}}` in this text"),
                            span,
                        ));
                        return None;
                    };
                    parts.push(Expr::String(std::mem::take(&mut plain), span));
                    parts.push(Expr::Call {
                        callee: Box::new(Expr::Identifier("to_text".into(), span)),
                        args: vec![value],
                        span,
                    });
                }
                _ => plain.push(c),
            }
        }
        parts.push(Expr::String(plain, span));
        parts.into_iter().reduce(|left, right| Expr::Binary {
            left: Box::new(left),
            op: BinaryOp::Add,
            right: Box::new(right),
            span,
        })
    }
    fn statement(&mut self) -> Option<Stmt> {
        if self.at_word("try") && self.peek(1) == Some(&TokenKind::Colon) {
            return self.try_statement();
        }
        let is_async = self.at_word("async") && self.peek(1) == Some(&TokenKind::Fn);
        if is_async {
            self.advance();
        }
        // A function inside a function is a variable that holds it.
        if self.at(&TokenKind::Fn) && matches!(self.peek(1), Some(TokenKind::Identifier(_))) {
            let mut function = self.function()?;
            if is_async {
                function = asynchronous(function);
            }
            if function.return_type.is_none() {
                function.return_type = Some(TypeRef {
                    name: "void".into(),
                    span: function.span,
                });
            }
            let span = function.span;
            return Some(Stmt::Let {
                name: function.name.clone(),
                ty: None,
                value: Expr::Lambda(Box::new(function)),
                mutable: true,
                span,
            });
        }
        if self.at(&TokenKind::If) {
            return self.if_statement();
        }
        if self.at(&TokenKind::Match) {
            return self.match_statement();
        }
        if self.at(&TokenKind::While) {
            return self.while_statement();
        }
        if self.at(&TokenKind::For) {
            return self.for_in_statement();
        }
        if self.at_word("pass") && self.peek(1) == Some(&TokenKind::Newline) {
            let span = self.advance().span;
            self.line_end();
            return Some(Stmt::If {
                condition: Expr::Bool(false, span),
                then_body: vec![],
                else_body: vec![],
                span,
            });
        }
        if self.at_word("yield")
            && !matches!(
                self.peek(1),
                Some(TokenKind::Equal | TokenKind::Dot | TokenKind::Newline | TokenKind::LBracket)
            )
        {
            let start = self.advance().span;
            let value = self.values()?;
            self.line_end();
            self.yields = true;
            let to = sugar::name("agi_gen", start);
            return Some(Stmt::Expr(sugar::method(to, "give", vec![value])));
        }
        if self.at_word("assert") && self.peek(1) != Some(&TokenKind::LParen) {
            let start = self.advance().span;
            let condition = self.expression()?;
            let span = start.join(condition.span());
            let message = match self.eat(&TokenKind::Comma).is_some() {
                true => self.expression()?,
                false => Expr::String("assertion failed".into(), span),
            };
            self.line_end();
            let error = sugar::call(
                "Error",
                vec![Expr::String("assert".into(), span), message],
                span,
            );
            return Some(Stmt::If {
                condition,
                then_body: vec![],
                else_body: vec![Stmt::Expr(sugar::call("throw", vec![error], span))],
                span,
            });
        }
        if self.at(&TokenKind::Throw) {
            let start = self.advance().span.start;
            let value = self.expression()?;
            let span = self.span(start, value.span().end);
            self.line_end();
            return Some(Stmt::Expr(Expr::Call {
                callee: Box::new(Expr::Identifier(
                    "throw".to_string(),
                    self.span(start, start + 5),
                )),
                args: vec![value],
                span,
            }));
        }
        if self.at(&TokenKind::Let) || self.at(&TokenKind::Const) {
            let mutable = self.at(&TokenKind::Let);
            let start = self.advance().span.start;
            let (name, own) = self.identifier("expected variable name")?;
            if self.at(&TokenKind::Comma) {
                return self.unpack(name, mutable, own);
            }
            let ty = if self.eat(&TokenKind::Colon).is_some() {
                Some(self.type_ref()?)
            } else {
                None
            };
            self.expect(&TokenKind::Equal, "E110", "expected `=`")?;
            let value = self.values()?;
            let end = value.span().end;
            self.line_end();
            return Some(Stmt::Let {
                name,
                ty,
                value,
                mutable,
                span: self.span(start, end),
            });
        }
        if self.at(&TokenKind::Return) {
            let start = self.advance().span.start;
            let value = if self.at(&TokenKind::Newline) {
                None
            } else {
                Some(self.values()?)
            };
            let end = value
                .as_ref()
                .map(Expr::span)
                .map(|s| s.end)
                .unwrap_or(start + 6);
            self.line_end();
            return Some(Stmt::Return {
                value,
                span: self.span(start, end),
            });
        }
        if self.at(&TokenKind::Break) {
            let token = self.advance().clone();
            self.line_end();
            return Some(Stmt::Break { span: token.span });
        }
        if self.at(&TokenKind::Continue) {
            let token = self.advance().clone();
            self.line_end();
            return Some(Stmt::Continue { span: token.span });
        }
        let expr = self.expression()?;
        if self.at(&TokenKind::Comma) {
            return self.assign_many(expr);
        }
        if self.eat(&TokenKind::Equal).is_some() {
            let value = self.values()?;
            let span = expr.span().join(value.span());
            self.line_end();
            return Some(Stmt::Assign {
                target: expr,
                value,
                span,
            });
        }
        if let Some(op) = self.compound_assignment_op() {
            let value = self.expression()?;
            let span = expr.span().join(value.span());
            self.line_end();
            return Some(Stmt::Assign {
                target: expr.clone(),
                value: Expr::Binary {
                    left: Box::new(expr),
                    op,
                    right: Box::new(value),
                    span,
                },
                span,
            });
        }
        self.line_end();
        Some(Stmt::Expr(expr))
    }
    fn if_statement(&mut self) -> Option<Stmt> {
        let start = self
            .expect(&TokenKind::If, "E133", "expected `if`")?
            .span
            .start;
        let condition = self.expression()?;
        self.expect(&TokenKind::Colon, "E134", "expected `:`")?;
        self.expect(&TokenKind::Newline, "E135", "expected newline")?;
        self.expect(&TokenKind::Indent, "E136", "expected indented if body")?;
        let then_body = self.block_statements()?;
        let mut else_body = vec![];
        let mut end = condition.span().end;
        if self.at(&TokenKind::Elif) {
            let elif_stmt = self.elif_clause()?;
            end = stmt_span_end(&elif_stmt);
            else_body.push(elif_stmt);
        } else if self.at(&TokenKind::Else) {
            self.advance();
            self.expect(&TokenKind::Colon, "E137", "expected `:`")?;
            self.expect(&TokenKind::Newline, "E138", "expected newline")?;
            self.expect(&TokenKind::Indent, "E139", "expected indented else body")?;
            else_body = self.block_statements()?;
            end = else_body.last().map(stmt_span_end).unwrap_or(end);
        } else {
            end = then_body.last().map(stmt_span_end).unwrap_or(end);
        }
        Some(Stmt::If {
            condition,
            then_body,
            else_body,
            span: self.span(start, end),
        })
    }
    fn match_statement(&mut self) -> Option<Stmt> {
        let start = self
            .expect(&TokenKind::Match, "E170", "expected `match`")?
            .span
            .start;
        let subject = self.expression()?;
        self.expect(&TokenKind::Colon, "E171", "expected `:`")?;
        self.expect(&TokenKind::Newline, "E172", "expected newline")?;
        self.expect(&TokenKind::Indent, "E173", "expected indented match body")?;
        let mut arms = vec![];
        while !self.at(&TokenKind::Dedent) && !self.at(&TokenKind::Eof) {
            if self.eat(&TokenKind::Newline).is_some() {
                continue;
            }
            let pattern = self.match_pattern()?;
            let pattern_span = pattern.span();
            let guard = match self.eat(&TokenKind::If).is_some() {
                true => Some(self.expression()?),
                false => None,
            };
            self.expect(
                &TokenKind::Colon,
                "E174",
                "expected `:` after match pattern",
            )?;
            self.expect(&TokenKind::Newline, "E175", "expected newline")?;
            self.expect(
                &TokenKind::Indent,
                "E176",
                "expected indented match arm body",
            )?;
            let body = self.block_statements()?;
            let end = body.last().map(stmt_span_end).unwrap_or(pattern_span.end);
            arms.push(MatchArm {
                pattern,
                guard,
                body,
                span: self.span(pattern_span.start, end),
            });
        }
        let end = self
            .expect(&TokenKind::Dedent, "E177", "expected end of match body")
            .map(|t| t.span.end)
            .unwrap_or(subject.span().end);
        Some(Stmt::Match {
            subject,
            arms,
            span: self.span(start, end),
        })
    }
    fn for_in_statement(&mut self) -> Option<Stmt> {
        let start = self
            .expect(&TokenKind::For, "E140", "expected `for`")?
            .span
            .start;
        let (first_name, _) = self.identifier("expected loop variable")?;
        let mut second_name = None;
        if self.eat(&TokenKind::Comma).is_some() {
            let (value_name, _) = self.identifier("expected loop value variable")?;
            second_name = Some(value_name);
        }
        self.expect(&TokenKind::In, "E141", "expected `in`")?;
        let iterable = self.expression()?;
        self.expect(&TokenKind::Colon, "E142", "expected `:`")?;
        self.expect(&TokenKind::Newline, "E143", "expected newline")?;
        self.expect(&TokenKind::Indent, "E144", "expected indented loop body")?;
        let body = self.block_statements()?;
        let end = body
            .last()
            .map(stmt_span_end)
            .unwrap_or(iterable.span().end);
        Some(Stmt::ForIn {
            key_name: first_name,
            value_name: second_name,
            iterable,
            body,
            span: self.span(start, end),
        })
    }
    fn elif_clause(&mut self) -> Option<Stmt> {
        let start = self
            .expect(&TokenKind::Elif, "E150", "expected `elif`")?
            .span
            .start;
        let condition = self.expression()?;
        self.expect(&TokenKind::Colon, "E151", "expected `:`")?;
        self.expect(&TokenKind::Newline, "E152", "expected newline")?;
        self.expect(&TokenKind::Indent, "E153", "expected indented elif body")?;
        let then_body = self.block_statements()?;
        let mut else_body = vec![];
        let mut end = then_body
            .last()
            .map(stmt_span_end)
            .unwrap_or(condition.span().end);
        if self.at(&TokenKind::Elif) {
            let nested = self.elif_clause()?;
            end = stmt_span_end(&nested);
            else_body.push(nested);
        } else if self.at(&TokenKind::Else) {
            self.advance();
            self.expect(&TokenKind::Colon, "E154", "expected `:`")?;
            self.expect(&TokenKind::Newline, "E155", "expected newline")?;
            self.expect(&TokenKind::Indent, "E156", "expected indented else body")?;
            else_body = self.block_statements()?;
            end = else_body.last().map(stmt_span_end).unwrap_or(end);
        }
        Some(Stmt::If {
            condition,
            then_body,
            else_body,
            span: self.span(start, end),
        })
    }
    fn while_statement(&mut self) -> Option<Stmt> {
        let start = self
            .expect(&TokenKind::While, "E146", "expected `while`")?
            .span
            .start;
        let condition = self.expression()?;
        self.expect(&TokenKind::Colon, "E147", "expected `:`")?;
        self.expect(&TokenKind::Newline, "E148", "expected newline")?;
        self.expect(&TokenKind::Indent, "E149", "expected indented loop body")?;
        let body = self.block_statements()?;
        let end = body
            .last()
            .map(stmt_span_end)
            .unwrap_or(condition.span().end);
        Some(Stmt::While {
            condition,
            body,
            span: self.span(start, end),
        })
    }
    fn block_statements(&mut self) -> Option<Vec<Stmt>> {
        let mut body = vec![];
        while !self.at(&TokenKind::Dedent) && !self.at(&TokenKind::Eof) {
            if self.eat(&TokenKind::Newline).is_some() {
                continue;
            }
            if let Some(stmt) = self.statement() {
                body.push(stmt);
                body.append(&mut self.after);
            } else {
                self.synchronize_line();
            }
        }
        self.expect(&TokenKind::Dedent, "E145", "expected end of block")?;
        Some(body)
    }
    fn expression(&mut self) -> Option<Expr> {
        self.conditional()
    }

    fn logical_or(&mut self) -> Option<Expr> {
        let mut left = self.logical_and()?;
        while self.eat(&TokenKind::Or).is_some() {
            let right = self.logical_and()?;
            let span = left.span().join(right.span());
            left = Expr::Binary {
                left: Box::new(left),
                op: BinaryOp::Or,
                right: Box::new(right),
                span,
            };
        }
        Some(left)
    }

    fn logical_and(&mut self) -> Option<Expr> {
        let mut left = self.comparison()?;
        while self.eat(&TokenKind::And).is_some() {
            let right = self.comparison()?;
            let span = left.span().join(right.span());
            left = Expr::Binary {
                left: Box::new(left),
                op: BinaryOp::And,
                right: Box::new(right),
                span,
            };
        }
        Some(left)
    }

    /// `not a == b` is `not (a == b)`.
    fn comparison(&mut self) -> Option<Expr> {
        if self.at(&TokenKind::Not) {
            let start = self.advance().span;
            let operand = self.comparison()?;
            let span = start.join(operand.span());
            return Some(Expr::Unary {
                op: UnaryOp::Not,
                operand: Box::new(operand),
                span,
            });
        }
        let mut left = self.bit_or()?;
        loop {
            if self.eat(&TokenKind::In).is_some() {
                left = self.contains(left, false)?;
                continue;
            }
            if self.at(&TokenKind::Not) && self.peek(1) == Some(&TokenKind::In) {
                self.advance();
                self.advance();
                left = self.contains(left, true)?;
                continue;
            }
            let op = if self.eat(&TokenKind::EqualEqual).is_some() {
                Some(BinaryOp::Equal)
            } else if self.eat(&TokenKind::BangEqual).is_some() {
                Some(BinaryOp::NotEqual)
            } else if self.eat(&TokenKind::LessEqual).is_some() {
                Some(BinaryOp::LessEqual)
            } else if self.eat(&TokenKind::GreaterEqual).is_some() {
                Some(BinaryOp::GreaterEqual)
            } else if self.eat(&TokenKind::Less).is_some() {
                Some(BinaryOp::Less)
            } else if self.eat(&TokenKind::Greater).is_some() {
                Some(BinaryOp::Greater)
            } else {
                None
            };

            if let Some(op) = op {
                let right = self.bit_or()?;
                left = self.chained(left, op, right)?;
            } else {
                break;
            }
        }
        Some(left)
    }

    fn bit_level(&mut self, level: u8) -> Option<Expr> {
        let next = |p: &mut Self| {
            if level == 3 {
                p.additive()
            } else {
                p.bit_level(level + 1)
            }
        };
        let mut left = next(self)?;
        loop {
            // `x |= 1` changes `x`.
            if self.peek(1) == Some(&TokenKind::Equal) {
                break;
            }
            let op = match level {
                0 if self.eat(&TokenKind::Pipe).is_some() => BinaryOp::BitOr,
                1 if self.eat(&TokenKind::Caret).is_some() => BinaryOp::BitXor,
                2 if self.eat(&TokenKind::Ampersand).is_some() => BinaryOp::BitAnd,
                3 if self.eat(&TokenKind::ShiftLeft).is_some() => BinaryOp::ShiftLeft,
                3 if self.eat(&TokenKind::ShiftRight).is_some() => BinaryOp::ShiftRight,
                _ => break,
            };
            let right = next(self)?;
            let span = left.span().join(right.span());
            left = Expr::Binary {
                left: Box::new(left),
                op,
                right: Box::new(right),
                span,
            };
        }
        Some(left)
    }

    /// `|` binds loosest, then `^`, `&`, and `<<` `>>` just above `+` `-`.
    fn bit_or(&mut self) -> Option<Expr> {
        self.bit_level(0)
    }

    fn additive(&mut self) -> Option<Expr> {
        let mut left = self.multiplicative()?;
        loop {
            let op = if self.eat(&TokenKind::Plus).is_some() {
                Some(BinaryOp::Add)
            } else if self.eat(&TokenKind::Minus).is_some() {
                Some(BinaryOp::Subtract)
            } else {
                None
            };
            if let Some(op) = op {
                let right = self.multiplicative()?;
                let span = left.span().join(right.span());
                left = Expr::Binary {
                    left: Box::new(left),
                    op,
                    right: Box::new(right),
                    span,
                };
            } else {
                break;
            }
        }
        Some(left)
    }

    fn multiplicative(&mut self) -> Option<Expr> {
        let mut left = self.unary()?;
        loop {
            if self.at(&TokenKind::Percent) && self.peek(1) == Some(&TokenKind::Equal) {
                break;
            }
            if self.at(&TokenKind::Slash) && self.peek(1) == Some(&TokenKind::Slash) {
                self.advance();
                self.advance();
                let right = self.unary()?;
                let span = left.span().join(right.span());
                left = sugar::call("@floor", vec![left, right], span);
                continue;
            }
            let op = if self.eat(&TokenKind::Star).is_some() {
                Some(BinaryOp::Multiply)
            } else if self.eat(&TokenKind::Slash).is_some() {
                Some(BinaryOp::Divide)
            } else if self.eat(&TokenKind::Percent).is_some() {
                Some(BinaryOp::Remainder)
            } else {
                None
            };
            if let Some(op) = op {
                let right = self.unary()?;
                let span = left.span().join(right.span());
                left = Expr::Binary {
                    left: Box::new(left),
                    op,
                    right: Box::new(right),
                    span,
                };
            } else {
                break;
            }
        }
        Some(left)
    }

    /// `-x` and `not x`. Negated numeric literals fold to negative literals.
    fn unary(&mut self) -> Option<Expr> {
        // `await f(x)` waits for the result of an `async fn`.
        if self.at_word("await")
            && matches!(
                self.peek(1),
                Some(TokenKind::Identifier(_) | TokenKind::LParen)
            )
        {
            let start = self.advance().span;
            let value = self.unary()?;
            let span = start.join(value.span());
            return Some(Expr::Call {
                callee: Box::new(Expr::MemberAccess {
                    object: Box::new(value),
                    member: "wait".into(),
                    span,
                }),
                args: vec![],
                span,
            });
        }
        let op = if self.at(&TokenKind::Minus) {
            UnaryOp::Negate
        } else if self.at(&TokenKind::Not) {
            UnaryOp::Not
        } else if self.at(&TokenKind::Ampersand) {
            UnaryOp::AddressOf
        } else if self.at(&TokenKind::Tilde) {
            UnaryOp::BitNot
        } else {
            let base = self.postfix()?;
            // `2 ** 3 ** 2` is 2 to the power of 9.
            if self.at(&TokenKind::Star) && self.peek(1) == Some(&TokenKind::Star) {
                self.advance();
                self.advance();
                let power = self.unary()?;
                let span = base.span().join(power.span());
                return Some(sugar::call("@power", vec![base, power], span));
            }
            return Some(base);
        };
        let op_start = self.advance().span.start;
        let operand = self.unary()?;
        let span = self.span(op_start, operand.span().end);
        Some(match (op, operand) {
            (UnaryOp::Negate, Expr::Integer(value, _)) => Expr::Integer(value.wrapping_neg(), span),
            (UnaryOp::Negate, Expr::Float(value, _)) => Expr::Float(-value, span),
            (op, operand) => Expr::Unary {
                op,
                operand: Box::new(operand),
                span,
            },
        })
    }

    fn postfix(&mut self) -> Option<Expr> {
        let mut expr = self.primary()?;
        loop {
            if self.at_dots() {
                break;
            }
            if self.eat(&TokenKind::Dot).is_some() {
                // `pair.0` is the first value of a tuple.
                if let TokenKind::Integer(number) = self.current().kind {
                    self.advance();
                    expr = sugar::member(expr, format!("item{number}"));
                    continue;
                }
                let (member, member_span) = self.identifier("expected member name after `.`")?;
                let span = expr.span().join(member_span);
                expr = Expr::MemberAccess {
                    object: Box::new(expr),
                    member,
                    span,
                };
                continue;
            }

            if self.eat(&TokenKind::LBracket).is_some() {
                expr = self.element(expr)?;
                continue;
            }

            if self.eat(&TokenKind::LParen).is_some() {
                let (args, end) = self.arguments()?;
                let span = self.span(expr.span().start, end);
                expr = Expr::Call {
                    callee: Box::new(expr),
                    args,
                    span,
                };
                continue;
            }

            break;
        }
        Some(expr)
    }

    fn primary(&mut self) -> Option<Expr> {
        let t = self.advance().clone();
        match t.kind {
            TokenKind::Fn => self.lambda(t.span),
            TokenKind::Identifier(n) if n == "f" && self.current().span.start == t.span.end => {
                if let TokenKind::String(text) = self.current().kind.clone() {
                    let span = t.span.join(self.advance().span);
                    return self.formatted_text(&text, span);
                }
                Some(Expr::Identifier(n, t.span))
            }
            TokenKind::Identifier(mut n) => {
                let mut span = t.span;
                if self.at(&TokenKind::Less) {
                    if let Some((arguments, end)) = self.type_arguments() {
                        n.push_str(&arguments);
                        span = span.join(end);
                    }
                }
                Some(Expr::Identifier(n, span))
            }
            TokenKind::Integer(v) => Some(Expr::Integer(v, t.span)),
            TokenKind::Float(v) => Some(Expr::Float(v, t.span)),
            TokenKind::String(v) => Some(Expr::String(v, t.span)),
            TokenKind::True => Some(Expr::Bool(true, t.span)),
            TokenKind::False => Some(Expr::Bool(false, t.span)),
            TokenKind::LBracket => {
                let mut items = vec![];
                self.skip_container_layout();
                if !self.at(&TokenKind::RBracket) {
                    loop {
                        items.push(self.expression()?);
                        self.skip_container_layout();
                        if items.len() == 1 && self.at(&TokenKind::For) {
                            let list = self.comprehension(items.remove(0))?;
                            self.skip_container_layout();
                            self.expect(&TokenKind::RBracket, "E124", "expected `]`")?;
                            return Some(list);
                        }
                        if self.eat(&TokenKind::Comma).is_none() {
                            break;
                        }
                        self.skip_container_layout();
                        // A comma can also follow the last one.
                        if matches!(self.current().kind, TokenKind::RBrace | TokenKind::RBracket) {
                            break;
                        }
                    }
                }
                self.skip_container_layout();
                let end = self
                    .expect(&TokenKind::RBracket, "E124", "expected `]`")?
                    .span
                    .end;
                Some(Expr::ListLiteral(items, self.span(t.span.start, end)))
            }
            TokenKind::LBrace => {
                let mut items = vec![];
                self.skip_container_layout();
                if !self.at(&TokenKind::RBrace) {
                    loop {
                        self.skip_container_layout();
                        let key_token = self.advance().clone();
                        let key = match key_token.kind {
                            TokenKind::String(value) | TokenKind::Identifier(value) => value,
                            // Keys of a Map<i64, ...>.
                            TokenKind::Integer(value) => value.to_string(),
                            TokenKind::Minus
                                if matches!(self.current().kind, TokenKind::Integer(_)) =>
                            {
                                match self.advance().kind {
                                    TokenKind::Integer(value) => format!("-{value}"),
                                    _ => String::new(),
                                }
                            }
                            _ => {
                                self.errors.push(Diagnostic::error(
                                    "E125",
                                    "expected object key",
                                    key_token.span,
                                ));
                                return None;
                            }
                        };
                        self.expect(&TokenKind::Colon, "E126", "expected `:` after object key")?;
                        let value = self.expression()?;
                        items.push((key, value));
                        self.skip_container_layout();
                        if self.eat(&TokenKind::Comma).is_none() {
                            break;
                        }
                        self.skip_container_layout();
                        // A comma can also follow the last one.
                        if matches!(self.current().kind, TokenKind::RBrace | TokenKind::RBracket) {
                            break;
                        }
                    }
                }
                self.skip_container_layout();
                let end = self
                    .expect(&TokenKind::RBrace, "E127", "expected `}`")?
                    .span
                    .end;
                Some(Expr::ObjectLiteral(items, self.span(t.span.start, end)))
            }
            TokenKind::LParen => {
                let x = self.values()?;
                self.expect(&TokenKind::RParen, "E121", "expected `)`")?;
                Some(x)
            }
            _ => {
                self.errors
                    .push(Diagnostic::error("E120", "expected expression", t.span));
                None
            }
        }
    }
    /// `<string, i64>` before `(`, or nothing if `<` compares.
    fn type_arguments(&mut self) -> Option<(String, Span)> {
        let (start, reported) = (self.cursor, self.errors.len());
        self.advance();
        let arguments = self.type_list();
        // `size_of(List<i64>)` has no `(` after the type.
        let good = arguments.is_some()
            && !self.half_shift
            && (self.at(&TokenKind::LParen)
                || self.at(&TokenKind::RParen)
                || self.at(&TokenKind::Dot));
        if !good {
            self.cursor = start;
            self.errors.truncate(reported);
            self.half_shift = false;
            return None;
        }
        arguments
    }
    /// The types and `>` after `<`.
    fn type_list(&mut self) -> Option<(String, Span)> {
        let mut names = vec![self.type_ref()?.name];
        while self.eat(&TokenKind::Comma).is_some() {
            names.push(self.type_ref()?.name);
        }
        // `ptr<ptr<u8>>` ends in one `>>` token, which closes both.
        let end = self.current().span;
        if self.at(&TokenKind::ShiftRight) {
            if self.half_shift {
                self.advance();
            }
            self.half_shift = !self.half_shift;
        } else {
            self.expect(&TokenKind::Greater, "E109", "expected `>`")?;
        }
        Some((format!("<{}>", names.join(",")), end))
    }
    fn type_ref(&mut self) -> Option<TypeRef> {
        if self.at(&TokenKind::Fn) {
            let mut span = self.advance().span;
            self.expect(&TokenKind::LParen, "E101", "expected `(`")?;
            let mut params = vec![];
            while !self.at(&TokenKind::RParen) {
                params.push(self.type_ref()?.name);
                if self.eat(&TokenKind::Comma).is_none() {
                    break;
                }
            }
            let end = self.expect(&TokenKind::RParen, "E102", "expected `)`")?;
            span = span.join(end.span);
            let mut result = "void".to_string();
            if self.eat(&TokenKind::Arrow).is_some() {
                let ty = self.type_ref()?;
                span = span.join(ty.span);
                result = ty.name;
            }
            return Some(TypeRef {
                name: format!("fn({})->{result}", params.join(",")),
                span,
            });
        }
        // `&T` borrows a T, `&mut T` borrows it to change (AGMEM-016I-04/05).
        if self.at(&TokenKind::Ampersand) {
            let start = self.advance().span;
            let mutable = matches!(self.peek(0), Some(TokenKind::Identifier(n)) if n == "mut");
            if mutable {
                self.advance();
            }
            let inner = self.type_ref()?;
            let wrapper = if mutable { "borrowed_mut" } else { "borrowed" };
            return Some(TypeRef {
                name: format!("{wrapper}<{}>", inner.name),
                span: start.join(inner.span),
            });
        }
        // `(i64, string)`
        if self.at(&TokenKind::LParen) {
            let start = self.advance().span;
            let mut names = vec![];
            while !self.at(&TokenKind::RParen) {
                names.push(self.type_ref()?.name);
                if self.eat(&TokenKind::Comma).is_none() {
                    break;
                }
            }
            let end = self.expect(&TokenKind::RParen, "E102", "expected `)`")?;
            let span = start.join(end.span);
            if !(2..=6).contains(&names.len()) {
                self.errors
                    .push(Diagnostic::error("E193", "a tuple has 2 to 6 values", span));
            }
            let name = format!("Tuple{}<{}>", names.len(), names.join(","));
            return Some(self.maybe(TypeRef { name, span }));
        }
        let (mut name, mut span) = self.identifier("expected type name")?;
        if self.eat(&TokenKind::Less).is_some() {
            let (arguments, end) = self.type_list()?;
            name.push_str(&arguments);
            span = span.join(end);
        }
        Some(self.maybe(TypeRef { name, span }))
    }
    /// `string?` is text or nothing.
    fn maybe(&mut self, mut ty: TypeRef) -> TypeRef {
        while let Some(end) = self.eat(&TokenKind::Question).map(|t| t.span) {
            ty.span = ty.span.join(end);
            ty.name = format!("Option<{}>", ty.name);
        }
        ty
    }
    fn identifier(&mut self, msg: &str) -> Option<(String, Span)> {
        let t = self.advance().clone();
        if let TokenKind::Identifier(n) = t.kind {
            Some((n, t.span))
        } else {
            self.errors.push(Diagnostic::error("E107", msg, t.span));
            None
        }
    }
    fn module_path(&mut self, msg: &str) -> Option<(String, usize)> {
        let (mut path, first_span) = self.identifier(msg)?;
        let mut end = first_span.end;
        while self.eat(&TokenKind::Dot).is_some() {
            let (segment, span) = self.identifier("expected module path segment")?;
            path.push('.');
            path.push_str(&segment);
            end = span.end;
        }
        Some((path, end))
    }
    fn line_end(&mut self) {
        if self.eat(&TokenKind::Newline).is_none()
            && !self.at(&TokenKind::Dedent)
            && !self.at(&TokenKind::Eof)
        {
            let s = self.current().span;
            self.errors
                .push(Diagnostic::error("E108", "expected end of line", s));
            self.synchronize_line();
        }
    }
    fn synchronize(&mut self) {
        while !self.at(&TokenKind::Eof) && !self.at(&TokenKind::Fn) && !self.at(&TokenKind::Class) {
            self.advance();
        }
    }
    fn synchronize_line(&mut self) {
        while !self.at(&TokenKind::Eof)
            && !self.at(&TokenKind::Newline)
            && !self.at(&TokenKind::Dedent)
        {
            self.advance();
        }
        self.eat(&TokenKind::Newline);
    }
    fn skip_newlines(&mut self) {
        while self.eat(&TokenKind::Newline).is_some() {}
    }
    fn skip_until_newline(&mut self) {
        while !self.at(&TokenKind::Eof) && !self.at(&TokenKind::Newline) {
            self.advance();
        }
    }
    fn compound_assignment_op(&mut self) -> Option<BinaryOp> {
        if self.eat(&TokenKind::PlusEqual).is_some() {
            Some(BinaryOp::Add)
        } else if self.eat(&TokenKind::MinusEqual).is_some() {
            Some(BinaryOp::Subtract)
        } else if self.eat(&TokenKind::StarEqual).is_some() {
            Some(BinaryOp::Multiply)
        } else if self.eat(&TokenKind::SlashEqual).is_some() {
            Some(BinaryOp::Divide)
        } else {
            let op = match self.current().kind {
                TokenKind::Percent => BinaryOp::Remainder,
                TokenKind::Pipe => BinaryOp::BitOr,
                TokenKind::Ampersand => BinaryOp::BitAnd,
                TokenKind::Caret => BinaryOp::BitXor,
                TokenKind::ShiftLeft => BinaryOp::ShiftLeft,
                TokenKind::ShiftRight => BinaryOp::ShiftRight,
                _ => return None,
            };
            if self.peek(1) != Some(&TokenKind::Equal) {
                return None;
            }
            self.advance();
            self.advance();
            Some(op)
        }
    }
    fn skip_container_layout(&mut self) {
        loop {
            let consumed = self.eat(&TokenKind::Newline).is_some()
                || self.eat(&TokenKind::Indent).is_some()
                || self.eat(&TokenKind::Dedent).is_some();
            if !consumed {
                break;
            }
        }
    }
    fn expect(&mut self, k: &TokenKind, code: &'static str, msg: &str) -> Option<&Token> {
        if self.at(k) {
            Some(self.advance())
        } else {
            let s = self.current().span;
            self.errors.push(Diagnostic::error(code, msg, s));
            None
        }
    }
    fn eat(&mut self, k: &TokenKind) -> Option<&Token> {
        if self.at(k) {
            Some(self.advance())
        } else {
            None
        }
    }
    fn at(&self, k: &TokenKind) -> bool {
        std::mem::discriminant(&self.current().kind) == std::mem::discriminant(k)
    }
    fn current(&self) -> &Token {
        &self.tokens[self.cursor.min(self.tokens.len() - 1)]
    }
    fn advance(&mut self) -> &Token {
        let i = self.cursor;
        self.cursor = (self.cursor + 1).min(self.tokens.len());
        &self.tokens[i.min(self.tokens.len() - 1)]
    }
}

fn stmt_span_end(stmt: &Stmt) -> usize {
    match stmt {
        Stmt::Let { span, .. }
        | Stmt::Assign { span, .. }
        | Stmt::Return { span, .. }
        | Stmt::Break { span, .. }
        | Stmt::Continue { span, .. }
        | Stmt::If { span, .. }
        | Stmt::Match { span, .. }
        | Stmt::While { span, .. }
        | Stmt::Try { span, .. }
        | Stmt::ForIn { span, .. } => span.end,
        Stmt::Expr(expr) => expr.span().end,
    }
}

enum Item {
    Module(ModuleDecl),
    Import(ImportDecl),
    Struct(StructDecl),
    Enum(EnumDecl),
    Alias(TypeAliasDecl),
    Functions(Vec<Function>),
    Class(classes::Class),
    Data(sugar::DataEnum),
    Extern(ExternDecl),
    Global(Stmt),
}
#[cfg(test)]
mod tests {
    use super::*;
    use agilang_lexer::lex;
    use agilang_source::SourceFile;
    #[test]
    fn parses_main() {
        let s = SourceFile::new(
            "x.agi",
            "fn main() -> i32:\n    let chain_id: i64 = 1990\n    return 0\n",
        );
        let p = parse(&lex(&s).unwrap()).unwrap();
        assert!(p.module_name.is_none());
        assert!(p.imports.is_empty());
        assert!(p.structs.is_empty());
        assert!(p.enums.is_empty());
        assert!(p.aliases.is_empty());
        assert_eq!(p.functions[0].name, "main");
        assert_eq!(p.functions[0].body.len(), 2);
    }

    #[test]
    fn function_body_can_start_with_comments() {
        let s = SourceFile::new(
            "x.agi",
            "fn main() -> i32:\n    # first\n\n    # second\n    return 0\n",
        );
        let p = parse(&lex(&s).unwrap()).unwrap();
        assert_eq!(p.functions[0].body.len(), 1);
    }

    #[test]
    fn comments_do_not_replace_function_indentation() {
        let s = SourceFile::new("x.agi", "fn main() -> i32:\n    # comment\nreturn 0\n");
        assert!(parse(&lex(&s).unwrap()).is_err());
    }

    #[test]
    fn parses_module_and_imports() {
        let s = SourceFile::new(
            "x.agi",
            "module App.Controllers.InvoiceController\nimport App.Services.TaxService\nimport App.Models.Invoice\n\nfn main() -> i32:\n    return 0\n",
        );
        let p = parse(&lex(&s).unwrap()).unwrap();
        assert_eq!(
            p.module_name.as_ref().unwrap().path,
            "App.Controllers.InvoiceController"
        );
        assert_eq!(p.imports.len(), 2);
        assert_eq!(p.imports[0].path, "App.Services.TaxService");
        assert_eq!(p.imports[1].path, "App.Models.Invoice");
    }

    #[test]
    fn parses_struct_declaration() {
        let s = SourceFile::new(
            "x.agi",
            "struct Point:\n    x: i32\n    y: i32\n\nfn main() -> i32:\n    return 0\n",
        );
        let p = parse(&lex(&s).unwrap()).unwrap();
        assert_eq!(p.structs.len(), 1);
        assert_eq!(p.structs[0].name, "Point");
        assert_eq!(p.structs[0].fields.len(), 2);
        assert_eq!(p.structs[0].fields[0].name, "x");
        assert_eq!(p.structs[0].fields[1].name, "y");
    }

    #[test]
    fn parses_enum_declaration() {
        let s = SourceFile::new(
            "x.agi",
            "enum Status:\n    Pending\n    Active\n    Suspended\n\nfn main() -> i32:\n    return 0\n",
        );
        let p = parse(&lex(&s).unwrap()).unwrap();
        assert_eq!(p.enums.len(), 1);
        assert_eq!(p.enums[0].name, "Status");
        assert_eq!(p.enums[0].variants.len(), 3);
        assert_eq!(p.enums[0].variants[1].name, "Active");
    }

    #[test]
    fn parses_match_statement() {
        let s = SourceFile::new(
            "x.agi",
            "enum Status:\n    Pending\n    Active\n\nfn main() -> i32:\n    let status: Status = Status.Active\n    match status:\n        Status.Active:\n            return 1\n        _:\n            return 0\n",
        );
        let p = parse(&lex(&s).unwrap()).unwrap();
        assert!(matches!(p.functions[0].body[1], Stmt::Match { .. }));
    }

    #[test]
    fn parses_type_alias_declaration() {
        let s = SourceFile::new(
            "x.agi",
            "type UserId = i64\n\nfn main() -> i32:\n    let id: UserId = 7\n    return 0\n",
        );
        let p = parse(&lex(&s).unwrap()).unwrap();
        assert_eq!(p.aliases.len(), 1);
        assert_eq!(p.aliases[0].name, "UserId");
        assert_eq!(p.aliases[0].target.name, "i64");
    }

    #[test]
    fn parses_postfix_member_index_and_call() {
        let s = SourceFile::new(
            "x.agi",
            "fn main() -> i32:\n    print(result.final_patient.history[0].to_string())\n    return 0\n",
        );
        let p = parse(&lex(&s).unwrap()).unwrap();
        assert_eq!(p.functions[0].body.len(), 2);
    }

    #[test]
    fn parses_list_literal_and_comparisons() {
        let s = SourceFile::new(
            "x.agi",
            "fn main() -> i32:\n    let values = [1.0, 2.0, 3.0]\n    print(values[0] == 1.0 and values[1] > 1.5)\n    return 0\n",
        );
        let p = parse(&lex(&s).unwrap()).unwrap();
        assert_eq!(p.functions[0].body.len(), 3);
    }

    #[test]
    fn parses_unary_negation_and_not() {
        let s = SourceFile::new(
            "x.agi",
            "fn main() -> i32:\n    let a: i64 = -1\n    let b: f64 = -2.5\n    let c: i64 = -a * 3\n    let d: bool = not true\n    return 0\n",
        );
        let p = parse(&lex(&s).unwrap()).unwrap();
        let body = &p.functions[0].body;
        let value = |i: usize| match &body[i] {
            Stmt::Let { value, .. } => value.clone(),
            other => panic!("expected let, got {other:?}"),
        };
        assert!(matches!(value(0), Expr::Integer(-1, _)));
        assert!(matches!(value(1), Expr::Float(v, _) if v == -2.5));
        // Unary binds tighter than `*`: (-a) * 3
        assert!(matches!(
            value(2),
            Expr::Binary { op: BinaryOp::Multiply, ref left, .. }
                if matches!(**left, Expr::Unary { op: UnaryOp::Negate, .. })
        ));
        assert!(matches!(
            value(3),
            Expr::Unary {
                op: UnaryOp::Not,
                ..
            }
        ));
    }

    #[test]
    fn parses_assignment_statement() {
        let s = SourceFile::new(
            "x.agi",
            "fn main() -> i32:\n    let values = [1.0, 2.0, 3.0]\n    values[0] = 9.0\n    return 0\n",
        );
        let p = parse(&lex(&s).unwrap()).unwrap();
        assert_eq!(p.functions[0].body.len(), 3);
        assert!(matches!(p.functions[0].body[1], Stmt::Assign { .. }));
    }

    #[test]
    fn parses_while_statement() {
        let s = SourceFile::new(
            "x.agi",
            "fn main() -> i32:\n    let value = 0\n    while value < 3:\n        print(value)\n        value = value + 1\n    return 0\n",
        );
        let p = parse(&lex(&s).unwrap()).unwrap();
        assert_eq!(p.functions[0].body.len(), 3);
        assert!(matches!(p.functions[0].body[1], Stmt::While { .. }));
    }

    #[test]
    fn parses_elif_statement() {
        let s = SourceFile::new(
            "x.agi",
            "fn main() -> i32:\n    let value = 1\n    if value == 0:\n        return 0\n    elif value == 1:\n        return 1\n    else:\n        return 2\n",
        );
        let p = parse(&lex(&s).unwrap()).unwrap();
        assert_eq!(p.functions[0].body.len(), 2);
        match &p.functions[0].body[1] {
            Stmt::If { else_body, .. } => {
                assert!(matches!(else_body.first(), Some(Stmt::If { .. })));
            }
            other => panic!("expected if statement, got {other:?}"),
        }
    }

    #[test]
    fn parses_compound_assignment_statement() {
        let s = SourceFile::new(
            "x.agi",
            "fn main() -> i32:\n    let value = 1\n    value += 2\n    return value\n",
        );
        let p = parse(&lex(&s).unwrap()).unwrap();
        assert_eq!(p.functions[0].body.len(), 3);
        assert!(matches!(p.functions[0].body[1], Stmt::Assign { .. }));
    }

    #[test]
    fn parses_break_and_continue_statements() {
        let s = SourceFile::new(
            "x.agi",
            "fn main() -> i32:\n    while true:\n        continue\n        break\n    return 0\n",
        );
        let p = parse(&lex(&s).unwrap()).unwrap();
        match &p.functions[0].body[0] {
            Stmt::While { body, .. } => {
                assert!(matches!(body[0], Stmt::Continue { .. }));
                assert!(matches!(body[1], Stmt::Break { .. }));
            }
            other => panic!("expected while statement, got {other:?}"),
        }
    }

    #[test]
    fn parses_object_literal() {
        let s = SourceFile::new(
            "x.agi",
            "fn main() -> i32:\n    let request = {\"method\": \"GET\", \"timeout_ms\": 1000}\n    return 0\n",
        );
        let p = parse(&lex(&s).unwrap()).unwrap();
        assert_eq!(p.functions[0].body.len(), 2);
    }
}
