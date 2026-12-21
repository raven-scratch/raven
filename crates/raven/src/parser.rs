//! The raven parser: a recursive-descent parser over one file's tokens.
//!
//! It produces [`crate::ast::File`] and nothing else. Everything that can be
//! decided from the token stream alone is decided here — including the rewrite
//! that keeps the surface grammar small:
//!
//! * `while c { … }` and `loop { … }` become calls to `while_loop` and
//!   `loop_forever`. `for` is a real statement form lowered by the compiler.
//!
//! `x += e` is not rewritten into a macro, because a Scratch variable and a VMS
//! cell change by different blocks; it becomes the core node
//! [`crate::ast::Stmt::CompoundAssign`]. Nothing else about the language is
//! visible at this layer, which is why the rest of the compiler never has to ask
//! whether a construct was written with sugar.

use raven_scratch::diag::{Result, Source};

use crate::ast::*;
use crate::diag::Span;
use crate::lexer::{self, InterpPart as LexPart, Kw, Tok, Token, P};
use crate::ty::{Scalar, Ty};

/// Parse one file.
pub fn parse(source: &Source) -> Result<File> {
    let lexed = lexer::lex(source)?;
    let mut parser = Parser {
        src: source,
        toks: lexed.tokens,
        at: 0,
    };
    parser.file()
}

struct Parser<'a> {
    src: &'a Source,
    toks: Vec<Token>,
    at: usize,
}

/// One outer attribute written as `#[name(args)]` before an item.
#[derive(Clone, Debug)]
struct Attribute {
    name: Ident,
    args: Vec<AttributeArg>,
    span: Span,
}

#[derive(Clone, Debug)]
enum AttributeArg {
    Number(String, Span),
    Str(String, Span),
}

impl Parser<'_> {
    // -- token helpers ----------------------------------------------------

    fn peek(&self) -> &Tok {
        &self.toks[self.at.min(self.toks.len() - 1)].tok
    }

    fn peek_n(&self, n: usize) -> &Tok {
        &self.toks[(self.at + n).min(self.toks.len() - 1)].tok
    }

    fn span(&self) -> Span {
        self.toks[self.at.min(self.toks.len() - 1)].span
    }

    fn span_n(&self, n: usize) -> Span {
        self.toks[(self.at + n).min(self.toks.len() - 1)].span
    }

    fn bump(&mut self) -> Token {
        let token = self.toks[self.at.min(self.toks.len() - 1)].clone();
        if self.at < self.toks.len() - 1 {
            self.at += 1;
        }
        token
    }

    fn at_punct(&self, p: P) -> bool {
        matches!(self.peek(), Tok::Punct(q) if *q == p)
    }

    fn at_punct_n(&self, n: usize, p: P) -> bool {
        matches!(self.peek_n(n), Tok::Punct(q) if *q == p)
    }

    fn at_kw(&self, k: Kw) -> bool {
        matches!(self.peek(), Tok::Kw(q) if *q == k)
    }

    /// `a` immediately followed by `b` with no space between: this is what tells
    /// `x += 1` from `x + = 1`.
    fn adjacent(&self, a: Span, b: Span) -> bool {
        a.pos.line == b.pos.line && a.pos.col + a.len == b.pos.col
    }

    fn eat(&mut self, p: P) -> bool {
        if self.at_punct(p) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn eat_kw(&mut self, k: Kw) -> bool {
        if self.at_kw(k) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, p: P) -> Result<Token> {
        if self.at_punct(p) {
            Ok(self.bump())
        } else {
            Err(self.expected(&format!("`{}`", p.text())))
        }
    }

    fn expect_kw(&mut self, k: Kw) -> Result<Token> {
        if self.at_kw(k) {
            Ok(self.bump())
        } else {
            Err(self.expected(&format!("`{}`", k.text())))
        }
    }

    fn expect_ident(&mut self, what: &str) -> Result<Ident> {
        match self.peek().clone() {
            Tok::Ident(name) => {
                let token = self.bump();
                Ok(Ident::new(name, token.span))
            }
            other => Err(self.expected(&format!("{what}, found {}", other.describe()))),
        }
    }

    /// A path segment after `::`. A keyword is allowed here, because a name that
    /// follows `::` can only be an item — which is how `events::broadcast` and
    /// `control::while` are spelled.
    fn expect_segment(&mut self) -> Result<Ident> {
        match self.peek().clone() {
            Tok::Ident(name) => {
                let token = self.bump();
                Ok(Ident::new(name, token.span))
            }
            Tok::Kw(kw) => {
                let token = self.bump();
                Ok(Ident::new(kw.text(), token.span))
            }
            other => Err(self.expected(&format!("a path segment, found {}", other.describe()))),
        }
    }

    fn expect_str(&mut self, what: &str) -> Result<(String, Span)> {
        match self.peek().clone() {
            Tok::Str(text) => {
                let token = self.bump();
                Ok((text, token.span))
            }
            other => Err(self.expected(&format!("{what}, found {}", other.describe()))),
        }
    }

    fn expected(&self, what: &str) -> raven_scratch::diag::Error {
        let span = self.span();
        let mut error: raven_scratch::diag::Error = self
            .src
            .error(span.pos, format!("expected {what}"))
            .span(span.len.max(1))
            .into();
        if let Some(hint) = self.hint() {
            error = error.note(hint);
        }
        error
    }

    fn hint(&self) -> Option<String> {
        match self.peek() {
            Tok::Eof => Some("the file ends here".to_string()),
            _ => None,
        }
    }

    fn err(&self, span: Span, message: impl Into<String>) -> raven_scratch::diag::Error {
        self.src
            .error(span.pos, message)
            .span(span.len.max(1))
            .into()
    }

    // -- file -------------------------------------------------------------

    fn file(&mut self) -> Result<File> {
        let start = self.span();
        let mut uses = Vec::new();
        while self.at_kw(Kw::Use) {
            uses.push(self.use_decl()?);
        }
        let mut items = Vec::new();
        while !matches!(self.peek(), Tok::Eof) {
            items.extend(self.item()?);
        }
        if items.is_empty() && uses.is_empty() {
            return Err(self.err(start, "this file is empty"));
        }
        Ok(File {
            path: self.src.path.clone(),
            uses,
            items,
            span: start,
        })
    }

    fn use_decl(&mut self) -> Result<UseDecl> {
        let start = self.expect_kw(Kw::Use)?.span;
        let mut segments = vec![self.expect_ident("a module path")?];
        let mut names = None;
        loop {
            if !self.at_punct(P::ColonColon) {
                break;
            }
            if matches!(self.peek_n(1), Tok::Punct(P::LBrace)) {
                self.bump();
                self.bump();
                let mut list = Vec::new();
                if !self.at_punct(P::RBrace) {
                    loop {
                        list.push(self.expect_ident("an item name")?);
                        if !self.eat(P::Comma) {
                            break;
                        }
                    }
                }
                self.expect(P::RBrace)?;
                names = Some(list);
                break;
            }
            self.bump();
            segments.push(self.expect_ident("a module path segment")?);
        }
        let semi = self.expect(P::Semi)?;
        let end = Span::new(semi.span.pos, 1);
        let span = Span::new(
            start.pos,
            if end.pos.line == start.pos.line {
                (end.pos.col - start.pos.col).max(1)
            } else {
                1
            },
        );
        let path = Path { span, segments };
        Ok(UseDecl { path, names, span })
    }

    fn item(&mut self) -> Result<Vec<Item>> {
        let attributes = self.attributes()?;
        let decorators = self.decorators()?;
        let public = self.eat_kw(Kw::Pub);
        if !attributes.is_empty() && !self.at_kw(Kw::Costume) && !self.at_kw(Kw::Sound) {
            return Err(self
                .err(
                    attributes[0].span,
                    "attributes are only understood by `costume` and `sound` declarations",
                )
                .note("write the attribute directly before the costume or sound it describes")
                .note("attribute macros are not part of raven yet"));
        }
        if self.at_kw(Kw::Stage) || self.at_kw(Kw::Sprite) {
            if public {
                return Err(self.err(self.span(), "`pub` does not apply to a target"));
            }
            self.reject_decorators(&decorators, "a target")?;
            return Ok(vec![Item::Target(self.target()?)]);
        }
        if self.at_kw(Kw::Use) {
            return Err(self.err(
                self.span(),
                "`use` must come before every other item in a file",
            ));
        }
        let span = self.span();
        let item = match self.peek().clone() {
            Tok::Kw(Kw::Var) => {
                return Err(self
                    .err(
                        span,
                        "`var` was removed from raven: a top-level declaration is `let`",
                    )
                    .note("write `let name: type = value;`, or `pub let` to share it with every target")
                    .note("inside a block, `let name = value;` is scoped to that block"));
            }
            Tok::Kw(Kw::Let) => {
                let mut decl = self.var_decl(public)?;
                decl.decorators = decorators;
                Item::Var(decl)
            }
            Tok::Kw(Kw::Const) => {
                self.reject_decorators(&decorators, "a constant")?;
                Item::Const(self.const_decl(public)?)
            }
            Tok::Kw(Kw::Struct) => {
                self.reject_decorators(&decorators, "a struct")?;
                Item::Struct(self.struct_decl(public)?)
            }
            Tok::Kw(Kw::Watch) => {
                return Err(self
                    .err(
                        span,
                        "`watch` is not part of raven 1.0: raven programs own no Scratch variables",
                    )
                    .note("all raven state lives in the VMS (`_vms` and its heap), never in a Scratch variable or list")
                    .note("remove the `watch`; use `raven expand` to inspect the generated VMS accesses"));
            }
            Tok::Kw(Kw::Broadcast) => {
                self.reject_decorators(&decorators, "a broadcast")?;
                if public {
                    return Err(self.err(span, "`pub` does not apply to a broadcast"));
                }
                Item::Broadcast(self.broadcast_decl()?)
            }
            Tok::Kw(Kw::Costume) => {
                self.reject_decorators(&decorators, "a costume")?;
                if public {
                    return Err(self.err(span, "`pub` does not apply to a costume"));
                }
                return self.costume_decl(attributes);
            }
            Tok::Kw(Kw::Sound) => {
                self.reject_decorators(&decorators, "a sound")?;
                if public {
                    return Err(self.err(span, "`pub` does not apply to a sound"));
                }
                return self.sound_decl(attributes);
            }
            Tok::Kw(Kw::Proc) => {
                return Err(self
                    .err(span, "`proc` was removed from raven: use `fn`")
                    .note("write `fn name(...) { ... }` for a function with no return value")
                    .note("add `warp` before the body (`fn name(...) warp { ... }`) to run it without screen refreshes")
                    .note("a function with a return value is `fn name(...) -> type { ... }`"));
            }
            Tok::Kw(Kw::Fn) => {
                self.reject_decorators(&decorators, "a function")?;
                Item::Fn(self.fn_decl(public)?)
            }
            Tok::Kw(Kw::Macro) => {
                self.reject_decorators(&decorators, "a macro")?;
                Item::Macro(self.macro_decl(public)?)
            }
            Tok::Kw(Kw::On) => {
                self.reject_decorators(&decorators, "a script")?;
                if public {
                    return Err(self.err(span, "`pub` does not apply to a script"));
                }
                Item::Script(self.script()?)
            }
            other => {
                let mut error = self.err(
                    span,
                    format!("expected an item, found {}", other.describe()),
                );
                if matches!(other, Tok::Ident(_)) && matches!(self.peek_n(1), Tok::Punct(P::LParen))
                {
                    error = error.note(
                        "a top-level call is not a script; wrap it in `on flag_clicked { … }`",
                    );
                }
                return Err(error);
            }
        };
        Ok(vec![item])
    }

    /// Decorators are deliberately not part of raven 1.0. They used to select
    /// raw Scratch storage, which breaks the VMS isolation guarantee; refuse the
    /// syntax outright instead of parsing and ignoring it.
    fn decorators(&mut self) -> Result<Vec<Decorator>> {
        if self.at_punct(P::At) {
            let at = self.bump().span;
            return Err(self
                .err(
                    at,
                    "decorators are not part of raven 1.0",
                )
                .note("raven programs may not select raw Scratch storage; every `let`, `list` and `map` is lowered into the VMS")
                .note("drop the decorator; if the declaration came from an older example, `raven expand` shows the VMS cells it now owns"));
        }
        Ok(Vec::new())
    }

    /// Refuse decorators on an item that cannot take one.
    fn reject_decorators(&self, decorators: &[Decorator], what: &str) -> Result<()> {
        let Some(first) = decorators.first() else {
            return Ok(());
        };
        Err(self
            .err(
                first.span,
                format!(
                    "`@{}` is a decorator, and {what} cannot take one",
                    first.name.name
                ),
            )
            .note(
                "decorators are not part of raven 1.0; every declaration is lowered into the VMS",
            ))
    }

    fn target(&mut self) -> Result<TargetDecl> {
        let start = self.span();
        let (kind, name) = if self.eat_kw(Kw::Stage) {
            (TargetKind::Stage, "Stage".to_string())
        } else {
            self.expect_kw(Kw::Sprite)?;
            let (name, _) = self.expect_str("a sprite name")?;
            (TargetKind::Sprite, name)
        };
        let items = self.braced_items()?;
        Ok(TargetDecl {
            kind,
            name,
            items,

            span: Span::new(start.pos, 6),
        })
    }

    fn braced_items(&mut self) -> Result<Vec<Item>> {
        self.expect(P::LBrace)?;
        let mut items = Vec::new();
        while !self.at_punct(P::RBrace) {
            if matches!(self.peek(), Tok::Eof) {
                return Err(self.err(self.span(), "unclosed `{`"));
            }
            if self.at_kw(Kw::Stage) || self.at_kw(Kw::Sprite) {
                return Err(self.err(
                    self.span(),
                    "a target cannot be declared inside another target",
                ));
            }
            items.extend(self.item()?);
        }
        self.expect(P::RBrace)?;
        Ok(items)
    }

    // -- declarations -----------------------------------------------------

    fn ty(&mut self) -> Result<Ty> {
        if self.at_kw(Kw::List) {
            let start = self.span();
            self.bump();
            self.expect(P::Lt)?;
            let element = self.ty()?;
            self.expect(P::Gt)?;
            if matches!(element, Ty::Struct(_)) {
                return Err(self
                    .err(start, "a `list` cannot hold structs")
                    .note("keep the struct in a `let` binding or a field; a container holds scalars or other containers"));
            }
            return Ok(Ty::list(element));
        }
        if self.at_kw(Kw::Map) {
            let start = self.span();
            self.bump();
            self.expect(P::Lt)?;
            let key = self.ty()?;
            self.expect(P::Comma)?;
            let value = self.ty()?;
            self.expect(P::Gt)?;
            if matches!(key, Ty::Struct(_)) || matches!(value, Ty::Struct(_)) {
                return Err(self
                    .err(start, "a `map` cannot hold structs")
                    .note("keep the struct in a `let` binding or a field; a container holds scalars or other containers"));
            }
            return Ok(Ty::map(key, value));
        }
        if let Tok::Ident(name) = self.peek().clone() {
            self.bump();
            if let Some(menu) = crate::menu::canonical_type_name(&name) {
                return Ok(Ty::Menu(menu));
            }
            return Ok(Ty::Struct(crate::ty::intern_struct(&name)));
        }
        Ok(match self.scalar("a type")? {
            Scalar::Num => Ty::Num,
            Scalar::Str => Ty::Str,
            Scalar::Bool => Ty::Bool,
        })
    }

    /// `struct Point { x: num, y: num }`
    fn struct_decl(&mut self, public: bool) -> Result<StructDecl> {
        let start = self.expect_kw(Kw::Struct)?.span;
        let name = self.expect_ident("a struct name")?;
        self.expect(P::LBrace)?;
        let mut fields: Vec<StructField> = Vec::new();
        while !self.at_punct(P::RBrace) {
            let field = self.expect_ident("a field name")?;
            self.expect(P::Colon)?;
            let ty = self.ty()?;
            if fields.iter().any(|f| f.name.name == field.name) {
                return Err(self.err(field.span, format!("`{}` is declared twice", field.name)));
            }
            fields.push(StructField { name: field, ty });
            if !self.eat(P::Comma) && !self.eat(P::Semi) {
                break;
            }
        }
        let end = self.expect(P::RBrace)?;
        if fields.is_empty() {
            return Err(self.err(start, format!("`{}` has no fields", name.name)));
        }
        Ok(StructDecl {
            public,
            name,
            fields,

            span: Span::new(
                start.pos,
                end.span.pos.col.saturating_sub(start.pos.col) + 1,
            ),
        })
    }

    fn scalar(&mut self, what: &str) -> Result<Scalar> {
        match self.peek().clone() {
            Tok::Kw(Kw::Num) => {
                self.bump();
                Ok(Scalar::Num)
            }
            Tok::Kw(Kw::Str) => {
                self.bump();
                Ok(Scalar::Str)
            }
            Tok::Kw(Kw::Bool) => {
                self.bump();
                Ok(Scalar::Bool)
            }
            other => Err(self.expected(&format!("{what}, found {}", other.describe()))),
        }
    }

    fn var_decl(&mut self, public: bool) -> Result<VarDecl> {
        let start = self.expect_kw(Kw::Let)?.span;
        let name = self.expect_ident("a name")?;
        let ty = if self.eat(P::Colon) {
            Some(self.ty()?)
        } else {
            None
        };
        self.expect(P::Eq)?;
        let init = self.initializer()?;
        let semi = self.expect(P::Semi)?;
        Ok(VarDecl {
            public,
            name,
            ty,
            init,
            // Decorators are rejected before a declaration is parsed.
            decorators: Vec::new(),

            span: Span::new(
                start.pos,
                semi.span.pos.col.saturating_sub(start.pos.col) + 1,
            ),
        })
    }

    fn const_decl(&mut self, public: bool) -> Result<ConstDecl> {
        let start = self.expect_kw(Kw::Const)?.span;
        let name = self.expect_ident("a constant name")?;
        if !self.at_punct(P::Colon) {
            return Err(self
                .err(name.span, format!("`{}` needs a type", name.name))
                .note("a constant is `const NAME: type = literal;`, for example `const MAX: num = 10;`"));
        }
        self.bump();
        let ty = self.ty()?;
        self.expect(P::Eq)?;
        let value = self.literal("a literal")?;
        let semi = self.expect(P::Semi)?;
        Ok(ConstDecl {
            public,
            name,
            ty,
            value,

            span: Span::new(
                start.pos,
                semi.span.pos.col.saturating_sub(start.pos.col) + 1,
            ),
        })
    }

    fn broadcast_decl(&mut self) -> Result<BroadcastDecl> {
        let start = self.expect_kw(Kw::Broadcast)?.span;
        let (name, _) = self.expect_str("a broadcast name")?;
        self.expect(P::Semi)?;
        Ok(BroadcastDecl { name, span: start })
    }

    fn attributes(&mut self) -> Result<Vec<Attribute>> {
        let mut attributes = Vec::new();
        while self.at_punct(P::Hash) {
            let start = self.bump().span;
            self.expect(P::LBracket)
                .map_err(|_| self.err(start, "an attribute is written `#[name(...)]`"))?;
            let name = self.expect_ident("an attribute name")?;
            let mut args = Vec::new();
            if self.eat(P::LParen) {
                if !self.at_punct(P::RParen) {
                    loop {
                        if matches!(self.peek(), Tok::Str(_)) {
                            let (text, span) = self.expect_str("a string attribute argument")?;
                            args.push(AttributeArg::Str(text, span));
                        } else {
                            let (text, span) = self.asset_number("an attribute argument")?;
                            args.push(AttributeArg::Number(text, span));
                        }
                        if !self.eat(P::Comma) {
                            break;
                        }
                    }
                }
                self.expect(P::RParen)?;
            }
            let end = self.expect(P::RBracket)?.span;
            let span = if end.pos.line == start.pos.line {
                Span::new(
                    start.pos,
                    (end.pos.col + end.len).saturating_sub(start.pos.col).max(1),
                )
            } else {
                start
            };
            attributes.push(Attribute { name, args, span });
        }
        Ok(attributes)
    }

    fn attribute_args<'a>(
        &self,
        attribute: &'a Attribute,
        count: usize,
        form: &str,
    ) -> Result<&'a [AttributeArg]> {
        if attribute.args.len() != count {
            return Err(self
                .err(
                    attribute.name.span,
                    format!("`{}` takes {count} argument(s)", attribute.name.name),
                )
                .note(format!("write `{form}`")));
        }
        Ok(&attribute.args)
    }

    fn attribute_number<'a>(&self, arg: &'a AttributeArg, what: &str) -> Result<(&'a str, Span)> {
        match arg {
            AttributeArg::Number(text, span) => Ok((text, *span)),
            AttributeArg::Str(_, span) => Err(self.err(*span, format!("{what} must be a number"))),
        }
    }

    fn attribute_string<'a>(&self, arg: &'a AttributeArg, what: &str) -> Result<(&'a str, Span)> {
        match arg {
            AttributeArg::Str(text, span) => Ok((text, *span)),
            AttributeArg::Number(_, span) => {
                Err(self.err(*span, format!("{what} must be a string")))
            }
        }
    }

    fn asset_number(&mut self, what: &str) -> Result<(String, Span)> {
        let start = self.span();
        let negative = if self.at_punct(P::Minus) {
            self.bump();
            true
        } else {
            false
        };
        match self.peek().clone() {
            Tok::Number(text) => {
                let token = self.bump();
                let text = if negative { format!("-{text}") } else { text };
                Ok((text, Span::new(start.pos, token.span.len.max(1))))
            }
            _ => {
                let sign = if negative { "-" } else { "" };
                Err(self.expected(&format!("{what} ({sign}number)")))
            }
        }
    }

    fn whole_number(&self, key: &str, text: &str, span: Span, positive: bool) -> Result<u32> {
        let value: f64 = text.parse().unwrap_or(f64::NAN);
        let range = if positive { "positive" } else { "non-negative" };
        if !value.is_finite()
            || value.fract() != 0.0
            || (positive && value < 1.0)
            || (!positive && value < 0.0)
            || value > u32::MAX as f64
        {
            return Err(self.err(span, format!("`{key}` must be a {range} whole number")));
        }
        Ok(value as u32)
    }

    fn costume_decl(&mut self, attributes: Vec<Attribute>) -> Result<Vec<Item>> {
        let start = self.expect_kw(Kw::Costume)?.span;
        if self.at_punct(P::LBracket) {
            return Err(self
                .err(self.span(), "bulk costume declarations are not supported")
                .note("declare each costume on its own line")
                .note("metadata is written as attributes before the declaration")
                .note("for example `#[center(0, 0)]\ncostume \"idle\" = \"assets/idle.svg\";`"));
        }
        let (name, _) = self.expect_str("a costume name")?;
        self.expect(P::Eq)?;
        let (path, path_span) = self.expect_str("an asset path")?;
        if self.at_punct(P::LBrace) {
            return Err(self
                .err(self.span(), "costume metadata is written as attributes")
                .note("put `#[center(x, y)]` or `#[bitmap_resolution(n)]` before `costume`")
                .note("for example `#[bitmap_resolution(2)]\ncostume \"idle\" = \"assets/idle.svg\";`"));
        }
        self.expect(P::Semi)?;
        let mut center = None;
        let mut bitmap_resolution = None;
        for attribute in attributes {
            match attribute.name.name.as_str() {
                "center" => {
                    if center.is_some() {
                        return Err(self.err(
                            attribute.name.span,
                            "the costume already has a `center` attribute",
                        ));
                    }
                    let args = self.attribute_args(&attribute, 2, "#[center(x, y)]")?;
                    let (x, x_span) = self.attribute_number(&args[0], "the rotation centre x")?;
                    let (y, y_span) = self.attribute_number(&args[1], "the rotation centre y")?;
                    for (text, span) in [(x, x_span), (y, y_span)] {
                        let parsed: f64 = text.parse().unwrap_or(f64::NAN);
                        if !parsed.is_finite() {
                            return Err(self.err(span, "`center` must use two finite numbers"));
                        }
                    }
                    center = Some((x.to_string(), y.to_string()));
                }
                "bitmap_resolution" => {
                    if bitmap_resolution.is_some() {
                        return Err(self.err(
                            attribute.name.span,
                            "the costume already has a `bitmap_resolution` attribute",
                        ));
                    }
                    let args = self.attribute_args(&attribute, 1, "#[bitmap_resolution(2)]")?;
                    let (text, span) = self.attribute_number(&args[0], "the bitmap resolution")?;
                    bitmap_resolution =
                        Some(self.whole_number("bitmap_resolution", text, span, true)?);
                }
                other => {
                    return Err(self
                        .err(
                            attribute.name.span,
                            format!("`costume` has no attribute `{other}`"),
                        )
                        .note("a costume accepts `#[center(x, y)]` and `#[bitmap_resolution(n)]`")
                        .note("attribute names are snake_case, for example `bitmap_resolution`"));
                }
            }
        }
        Ok(vec![Item::Costume(CostumeDecl {
            name,
            path,
            center,
            bitmap_resolution,
            span: start,
            path_span,
        })])
    }

    fn sound_decl(&mut self, attributes: Vec<Attribute>) -> Result<Vec<Item>> {
        let start = self.expect_kw(Kw::Sound)?.span;
        if self.at_punct(P::LBracket) {
            return Err(self
                .err(self.span(), "bulk sound declarations are not supported")
                .note("declare each sound on its own line")
                .note("metadata is written as attributes before the declaration")
                .note("for example `#[format(\"wav\")]\nsound \"beep\" = \"assets/beep.wav\";`"));
        }
        let (name, _) = self.expect_str("a sound name")?;
        self.expect(P::Eq)?;
        let (path, path_span) = self.expect_str("an asset path")?;
        if self.at_punct(P::LBrace) {
            return Err(self
                .err(self.span(), "sound metadata is written as attributes")
                .note("put `#[format(\"s\")]`, `#[rate(n)]` or `#[sample_count(n)]` before `sound`")
                .note("for example `#[rate(22050)]\nsound \"beep\" = \"assets/beep.wav\";`"));
        }
        self.expect(P::Semi)?;
        let mut format = None;
        let mut rate = None;
        let mut sample_count = None;
        for attribute in attributes {
            match attribute.name.name.as_str() {
                "format" => {
                    if format.is_some() {
                        return Err(self.err(
                            attribute.name.span,
                            "the sound already has a `format` attribute",
                        ));
                    }
                    let args = self.attribute_args(&attribute, 1, "#[format(\"wav\")]")?;
                    let (value, _) = self.attribute_string(&args[0], "the sound format")?;
                    format = Some(value.to_string());
                }
                "rate" => {
                    if rate.is_some() {
                        return Err(self.err(
                            attribute.name.span,
                            "the sound already has a `rate` attribute",
                        ));
                    }
                    let args = self.attribute_args(&attribute, 1, "#[rate(22050)]")?;
                    let (text, span) = self.attribute_number(&args[0], "the sample rate")?;
                    rate = Some(self.whole_number("rate", text, span, true)?);
                }
                "sample_count" => {
                    if sample_count.is_some() {
                        return Err(self.err(
                            attribute.name.span,
                            "the sound already has a `sample_count` attribute",
                        ));
                    }
                    let args = self.attribute_args(&attribute, 1, "#[sample_count(16000)]")?;
                    let (text, span) = self.attribute_number(&args[0], "the sample count")?;
                    sample_count = Some(self.whole_number("sample_count", text, span, false)?);
                }
                other => {
                    return Err(self
                        .err(
                            attribute.name.span,
                            format!("`sound` has no attribute `{other}`"),
                        )
                        .note("a sound accepts `#[format(\"wav\")]`, `#[rate(n)]` and `#[sample_count(n)]`")
                        .note("attribute names are snake_case, for example `sample_count`"));
                }
            }
        }
        Ok(vec![Item::Sound(SoundDecl {
            name,
            path,
            format,
            rate,
            sample_count,
            span: start,
            path_span,
        })])
    }

    fn fn_decl(&mut self, public: bool) -> Result<FnDecl> {
        let start = self.expect_kw(Kw::Fn)?.span;
        let name = self.expect_ident("a function name")?;
        self.expect(P::LParen)?;
        let mut params = Vec::new();
        if !self.at_punct(P::RParen) {
            loop {
                let param_span = self.span();
                let param_name = self.expect_ident("a parameter name")?;
                self.expect(P::Colon).map_err(|_| {
                    self.err(
                        param_name.span,
                        "every `fn` parameter states its type; write `name: num`",
                    )
                })?;
                let mode = if self.eat(P::Amp) {
                    if self.eat_kw(Kw::Mut) {
                        ParamMode::Mutable
                    } else {
                        ParamMode::Shared
                    }
                } else {
                    ParamMode::Value
                };
                let ty = self.ty()?;
                params.push(TypedParam {
                    name: param_name,
                    ty,
                    mode,
                    span: param_span,
                });
                if !self.eat(P::Comma) {
                    break;
                }
            }
        }
        self.expect(P::RParen)?;
        self.check_duplicates(
            &params.iter().map(|p| &p.name).collect::<Vec<_>>(),
            "parameter",
        )?;
        let ret = if self.eat(P::Arrow) {
            Some(self.ty()?)
        } else {
            None
        };
        let warp = self.eat_kw(Kw::Warp);
        self.expect(P::LBrace)?;
        let mut body = Vec::new();
        let mut tail = None;
        while !self.at_punct(P::RBrace) {
            if matches!(self.peek(), Tok::Eof) {
                return Err(self.err(self.span(), "unclosed `{`"));
            }
            let save = self.at;
            if let Ok(candidate) = self.struct_value() {
                if self.at_punct(P::RBrace) {
                    tail = Some(candidate);
                    break;
                }
            }
            self.at = save;
            body.push(self.stmt()?);
        }
        self.expect(P::RBrace)?;
        Ok(FnDecl {
            public,
            name,
            params,
            ret,
            warp,
            body,
            tail,
            span: start,
        })
    }

    fn macro_decl(&mut self, public: bool) -> Result<MacroDecl> {
        let start = self.expect_kw(Kw::Macro)?.span;
        let name = self.expect_ident("a macro name")?;
        self.expect(P::LParen)?;
        let mut params = Vec::new();
        let mut saw_default = false;
        if !self.at_punct(P::RParen) {
            loop {
                let param_span = self.span();
                let param_name = match self.peek().clone() {
                    Tok::Param(raw) => {
                        let token = self.bump();
                        Ident::new(raw, token.span)
                    }
                    other => {
                        return Err(self.expected(&format!(
                            "a macro parameter starting with `$`, found {}",
                            other.describe()
                        )))
                    }
                };
                self.expect(P::Colon).map_err(|_| {
                    self.err(
                        param_name.span,
                        "a macro parameter states its kind; write `$x: expr`",
                    )
                })?;
                let kind = self.macro_param_kind()?;
                let default = if self.eat(P::Eq) {
                    if !matches!(kind, MacroParamKind::Expr(_)) {
                        return Err(self
                            .err(
                                param_name.span,
                                "only an `expr` macro parameter can have a default",
                            )
                            .note(
                                "`ident` and `block` parameters are always supplied by the caller",
                            ));
                    }
                    saw_default = true;
                    Some(self.expr()?)
                } else {
                    if saw_default {
                        return Err(self
                            .err(
                                param_span,
                                "a macro parameter without a default cannot follow one with a default",
                            )
                            .note("put the defaulted parameters at the end of the list"));
                    }
                    None
                };
                params.push(MacroParam {
                    name: param_name,
                    kind,
                    default,
                    span: param_span,
                });
                if !self.eat(P::Comma) {
                    break;
                }
            }
        }
        self.expect(P::RParen)?;
        self.check_duplicates(
            &params.iter().map(|p| &p.name).collect::<Vec<_>>(),
            "macro parameter",
        )?;
        self.expect(P::Arrow)?;
        let (result, body) = if matches!(self.peek(), Tok::Ident(word) if word == "stmts") {
            self.bump();
            let body = self.block()?;
            (MacroResult::Stmts, MacroBody::Stmts(body))
        } else {
            let ty = self.ty()?;
            self.expect(P::LBrace)?;
            let expr = self.expr()?;
            self.expect(P::RBrace)?;
            (MacroResult::Expr(ty), MacroBody::Expr(expr))
        };
        Ok(MacroDecl {
            public,
            name,
            params,
            result,
            body,

            span: start,
        })
    }

    fn macro_param_kind(&mut self) -> Result<MacroParamKind> {
        let span = self.span();
        let word = self.expect_ident("a parameter kind")?;
        Ok(match word.name.as_str() {
            "expr" => {
                let ty = if self.at_punct(P::Lt) {
                    self.bump();
                    let ty = self.ty()?;
                    self.expect(P::Gt)?;
                    Some(ty)
                } else {
                    None
                };
                MacroParamKind::Expr(ty)
            }
            "ident" => MacroParamKind::Ident,
            "block" => MacroParamKind::Block,
            other => {
                return Err(self
                    .err(span, format!("unknown macro parameter kind `{other}`"))
                    .note("the kinds are `expr`, `expr<T>`, `ident` and `block`"))
            }
        })
    }

    fn script(&mut self) -> Result<ScriptDecl> {
        let start = self.expect_kw(Kw::On)?.span;
        let name = self.expect_ident("a hat name")?;
        let mut args = Vec::new();
        if self.eat(P::LParen) {
            if !self.at_punct(P::RParen) {
                loop {
                    args.push(self.expr()?);
                    if !self.eat(P::Comma) {
                        break;
                    }
                }
            }
            self.expect(P::RParen)?;
        }
        let body = self.block()?;
        Ok(ScriptDecl {
            hat: Hat {
                span: name.span,
                name,
                args,
            },
            body,

            span: start,
        })
    }

    fn check_duplicates(&self, names: &[&Ident], what: &str) -> Result<()> {
        for (index, name) in names.iter().enumerate() {
            if names[..index].iter().any(|other| other.name == name.name) {
                return Err(self.err(name.span, format!("duplicate {what} `{}`", name.name)));
            }
        }
        Ok(())
    }

    // -- statements -------------------------------------------------------

    fn block(&mut self) -> Result<Block> {
        self.expect(P::LBrace)?;
        let mut stmts = Vec::new();
        while !self.at_punct(P::RBrace) {
            if matches!(self.peek(), Tok::Eof) {
                return Err(self.err(self.span(), "unclosed `{`"));
            }
            stmts.push(self.stmt()?);
        }
        self.expect(P::RBrace)?;
        Ok(stmts)
    }

    fn stmt(&mut self) -> Result<Stmt> {
        let start = self.span();
        if self.at_kw(Kw::Pub) {
            return Err(self
                .err(
                    start,
                    "`pub` is only allowed on a top-level item, not inside a block or function body",
                )
                .note("a block `let` is already visible only inside its `{ … }`; remove the `pub`")
                .note("to share state, declare it at the top level of a target or module"));
        }
        if self.at_kw(Kw::Var) {
            return Err(self
                .err(start, "`var` was removed from raven: use `let`")
                .note("inside a block, `let name = value;` is scoped to its block")
                .note(
                    "a top-level `let` is initialised after the green flag; `pub let` shares it",
                ));
        }
        if self.at_kw(Kw::Let) {
            return self.let_stmt();
        }
        if self.at_kw(Kw::If) {
            return self.if_stmt();
        }
        if self.at_kw(Kw::Repeat) {
            self.bump();
            let times = self.expr()?;
            let body = self.block()?;
            return Ok(Stmt::Loop(LoopStmt {
                kind: LoopKind::Repeat(times),
                body,
                span: start,
            }));
        }
        if self.at_kw(Kw::RepeatUntil) {
            self.bump();
            let cond = self.expr()?;
            let body = self.block()?;
            return Ok(Stmt::Loop(LoopStmt {
                kind: LoopKind::RepeatUntil(cond),
                body,
                span: start,
            }));
        }
        if self.at_kw(Kw::Forever) {
            self.bump();
            let body = self.block()?;
            return Ok(Stmt::Loop(LoopStmt {
                kind: LoopKind::Forever,
                body,
                span: start,
            }));
        }
        if self.at_kw(Kw::Loop) {
            self.bump();
            let body = self.block()?;
            return Ok(Stmt::Macro(MacroCall {
                name: Ident::new(sugar::LOOP, start),
                args: vec![MacroArg::Block(body)],
                span: start,
            }));
        }
        if self.at_kw(Kw::While) {
            self.bump();
            let cond = self.expr()?;
            let body = self.block()?;
            return Ok(Stmt::Macro(MacroCall {
                name: Ident::new(sugar::WHILE, start),
                args: vec![MacroArg::Expr(cond), MacroArg::Block(body)],
                span: start,
            }));
        }
        if self.at_kw(Kw::For) {
            return self.for_stmt();
        }
        if self.at_kw(Kw::Match) {
            return self.match_stmt();
        }
        if let Tok::Param(name) = self.peek().clone() {
            // `$i = e;` and `$i += e;` assign to the name the caller supplied; a
            // bare `$body;` is the block a `block` parameter stands for.
            if self.at_punct_n(1, P::Eq) || self.compound_op_at(1).is_some() {
                let token = self.bump();
                let target = LValue {
                    name: Ident::new(format!("${name}"), token.span),
                    path: Vec::new(),
                    span: start,
                };
                return self.assign_or_compound(start, target);
            }
            self.bump();
            self.expect(P::Semi)?;
            return Ok(Stmt::Param(Ident::new(name, start)));
        }
        if self.at_kw(Kw::Return) {
            let start = self.bump().span;
            let value = if self.at_punct(P::Semi) {
                None
            } else {
                Some(self.struct_value()?)
            };
            self.expect(P::Semi)?;
            return Ok(Stmt::Return(ReturnStmt { value, span: start }));
        }
        self.call_or_assign()
    }

    fn let_stmt(&mut self) -> Result<Stmt> {
        let start = self.expect_kw(Kw::Let)?.span;
        let name = match self.peek().clone() {
            Tok::Param(raw) => {
                let token = self.bump();
                Ident::new(format!("${raw}"), token.span)
            }
            _ => self.expect_ident("a name")?,
        };
        let ty = if self.eat(P::Colon) {
            Some(self.ty()?)
        } else {
            None
        };
        self.expect(P::Eq)?;
        let value = self.struct_value()?;
        self.expect(P::Semi)?;
        Ok(Stmt::Let(LetStmt {
            name,
            ty,
            value,
            span: start,
        }))
    }

    fn if_stmt(&mut self) -> Result<Stmt> {
        let start = self.expect_kw(Kw::If)?.span;
        let cond = self.expr()?;
        let then_branch = self.block()?;
        let else_branch = if self.eat_kw(Kw::Else) {
            if self.at_kw(Kw::If) {
                // `else if` is `else { if … }`.
                Some(vec![self.if_stmt()?])
            } else {
                Some(self.block()?)
            }
        } else {
            None
        };
        Ok(Stmt::If(IfStmt {
            cond,
            then_branch,
            else_branch,
            span: start,
        }))
    }

    fn for_stmt(&mut self) -> Result<Stmt> {
        let start = self.expect_kw(Kw::For)?.span;
        let mut vars = vec![self.expect_ident("a loop variable")?];
        if self.eat(P::Comma) {
            let value = self.expect_ident("a map value variable")?;
            if value.name == vars[0].name {
                return Err(self
                    .err(
                        value.span,
                        format!("duplicate loop variable `{}`", value.name),
                    )
                    .note(
                        "name the key and the value differently, as in `for k, v in table { … }`",
                    ));
            }
            vars.push(value);
        }
        self.expect_kw(Kw::In)?;
        let from = self.expr()?;
        // Three shapes, one keyword: a half-open range, a closed range, and a
        // walk over a list or map.
        let range = |parser: &mut Self, inclusive: bool| -> Result<ForSource> {
            if vars.len() != 1 {
                return Err(parser
                    .err(start, "a range loop binds one variable")
                    .note("write `for i in 0..10 { … }`")
                    .note("a map is walked with `for k, v in map { … }`"));
            }
            let to = parser.expr()?;
            Ok(ForSource::Range {
                start: from.clone(),
                end: to,
                inclusive,
            })
        };
        let source = if self.eat(P::DotDot) {
            range(self, false)?
        } else if self.eat(P::DotDotEq) {
            range(self, true)?
        } else {
            ForSource::Each(from)
        };
        if !self.at_punct(P::LBrace) {
            return Err(self.for_shape_error(self.span()));
        }
        let body = self.block()?;
        Ok(Stmt::For(ForStmt {
            vars,
            source,
            body,
            span: start,
        }))
    }

    /// The three shapes a `for` has, for a header that is none of them.
    fn for_shape_error(&self, span: crate::diag::Span) -> raven_scratch::diag::Error {
        self.err(span, "a `for` loop walks a range, a list or a map")
            .note("write `for i in 0..10 { … }`, `for i in 0..=10 { … }`, `for x in items { … }` or `for k, v in table { … }`")
    }

    fn match_stmt(&mut self) -> Result<Stmt> {
        let start = self.expect_kw(Kw::Match)?.span;
        let subject = self.expr()?;
        self.expect(P::LBrace)?;
        let mut arms = Vec::new();
        while !self.at_punct(P::RBrace) {
            let arm_start = self.span();
            let pattern = if self.at_punct(P::Underscore) {
                self.bump();
                None
            } else if matches!(self.peek(), Tok::Ident(_)) {
                // A name in a pattern is a `const`; the checker resolves it.
                let mut segments = vec![self.expect_ident("a pattern")?];
                while self.at_punct(P::ColonColon) {
                    self.bump();
                    segments.push(self.expect_segment()?);
                }
                Some(Pattern::Name(Path {
                    span: arm_start,
                    segments,
                }))
            } else {
                Some(Pattern::Literal(self.literal("a pattern")?))
            };
            self.expect(P::FatArrow)?;
            let body = self.block()?;
            arms.push(MatchArm {
                pattern,
                body,
                span: arm_start,
            });
            if !self.eat(P::Comma) {
                break;
            }
        }
        self.expect(P::RBrace)?;
        if arms.is_empty() {
            return Err(self.err(start, "a `match` needs at least one arm"));
        }
        Ok(Stmt::Match(MatchStmt {
            subject,
            arms,
            span: start,
        }))
    }

    fn call_or_assign(&mut self) -> Result<Stmt> {
        let start = self.span();
        let mut segments = vec![match self.peek().clone() {
            // `sound::play(…)`: a module whose name is also a declaration
            // keyword, told apart from the declaration by the `::`.
            Tok::Kw(kw) if self.at_punct_n(1, P::ColonColon) => {
                let token = self.bump();
                Ident::new(kw.text(), token.span)
            }
            _ => self.expect_ident("a statement")?,
        }];
        while self.at_punct(P::ColonColon) {
            self.bump();
            segments.push(self.expect_segment()?);
        }
        let callee = Path {
            span: start,
            segments,
        };

        // `name!(…)`, `name![…]`, `name! { … }` — the explicit macro call.
        if self.at_punct(P::Bang) {
            if !callee.is_single() {
                return Err(self
                    .err(
                        callee.span,
                        "macros are called by name, not through a module path",
                    )
                    .note("import the macro with `use module::{name};` and write `name!(…)`"));
            }
            self.bump();
            let (args, block) = self.macro_args(true)?;
            if block {
                self.eat(P::Semi);
            } else {
                self.expect(P::Semi)?;
            }
            return Ok(Stmt::Macro(MacroCall {
                name: callee.last().clone(),
                args,
                span: start,
            }));
        }

        // The places inside the name this statement may write: `p.pos.x`,
        // `trail[1]`. A call never has one, so this is read before the
        // statement's own shape is known.
        let path = self.accessors()?;

        // `receiver.method(args);` — a VMS method used for its effect.
        if let Some(Accessor::Field(name)) = path.last() {
            if self.at_punct(P::LParen) && callee.is_single() {
                let mut receiver = Expr::Name(callee);
                for accessor in &path[..path.len() - 1] {
                    receiver = match accessor {
                        Accessor::Field(field) => Expr::Field {
                            base: Box::new(receiver),
                            name: field.clone(),
                            span: start,
                        },
                        Accessor::Index(index) => Expr::Index {
                            list: Box::new(receiver),
                            index: index.clone(),
                            span: start,
                        },
                    };
                }
                let args = self.args()?;
                let mut expr = Expr::Method {
                    receiver: Box::new(receiver),
                    name: name.clone(),
                    args,
                    span: start,
                };
                while self.at_punct(P::Dot) || self.at_punct(P::LBracket) {
                    if self.at_punct(P::LBracket) {
                        let span = self.bump().span;
                        let index = self.expr()?;
                        self.expect(P::RBracket)?;
                        expr = Expr::Index {
                            list: Box::new(expr),
                            index: Box::new(index),
                            span,
                        };
                    } else {
                        let span = self.bump().span;
                        let field = self.expect_ident("a field or method name")?;
                        if self.at_punct(P::LParen) {
                            let args = self.args()?;
                            expr = Expr::Method {
                                receiver: Box::new(expr),
                                name: field,
                                args,
                                span,
                            };
                        } else {
                            expr = Expr::Field {
                                base: Box::new(expr),
                                name: field,
                                span,
                            };
                        }
                    }
                }
                let Expr::Method {
                    receiver,
                    name,
                    args,
                    span,
                } = expr
                else {
                    return Err(self.err(start, "a method call statement must end in a method"));
                };
                self.expect(P::Semi)?;
                return Ok(Stmt::Method(MethodStmt {
                    receiver: *receiver,
                    name,
                    args,
                    span,
                }));
            }
        }

        // A compound assignment: `x += e`.
        if let Some(op) = self.eat_compound_op() {
            if !callee.is_single() {
                return Err(self.err(start, "only a variable can be assigned to"));
            }
            let target = LValue {
                name: callee.last().clone(),
                path,
                span: start,
            };
            let value = self.expr()?;
            self.expect(P::Semi)?;
            return Ok(Stmt::CompoundAssign(CompoundAssignStmt {
                target,
                op,
                value,
                span: start,
            }));
        }

        // `x = e`, `l[i] = e` or `p.field = e`.
        if self.at_punct(P::Eq) {
            return self.assign(start, callee, path);
        }

        if !path.is_empty() {
            return Err(self.err(start, format!("expected `=` after `{}`", callee.display())));
        }

        if !self.at_punct(P::LParen) {
            return Err(self
                .err(
                    start,
                    format!("expected `(` or `=` after `{}`", callee.display()),
                )
                .note(
                    "a statement is either a call `name(args);` or an assignment `name = value;`",
                ));
        }

        let args = self.args()?;
        let body_span = self.span();
        let body = if self.at_punct(P::LBrace) {
            Some(self.block()?)
        } else {
            None
        };
        if body.is_some() {
            self.eat(P::Semi);
        } else {
            self.expect(P::Semi)?;
        }
        Ok(Stmt::Call(CallStmt {
            callee,
            args,
            body_span,
            body,
            span: start,
        }))
    }

    /// `+=`, `-=`, `*=`, `/=`, `%=`, only when the two tokens are adjacent.
    fn compound_op_at(&self, offset: usize) -> Option<BinOp> {
        let Tok::Punct(p) = self.peek_n(offset) else {
            return None;
        };
        let op = match p {
            P::Plus => BinOp::Add,
            P::Minus => BinOp::Sub,
            P::Star => BinOp::Mul,
            P::Slash => BinOp::Div,
            P::Percent => BinOp::Rem,
            _ => return None,
        };
        if !self.at_punct_n(offset + 1, P::Eq)
            || !self.adjacent(self.span_n(offset), self.span_n(offset + 1))
        {
            return None;
        }
        Some(op)
    }

    fn compound_op_here(&self) -> Option<BinOp> {
        self.compound_op_at(0)
    }

    fn eat_compound_op(&mut self) -> Option<BinOp> {
        let op = self.compound_op_here()?;
        self.bump();
        self.bump();
        Some(op)
    }

    /// The rest of `x = e;` or `x += e;`, once the target has been read.
    fn assign_or_compound(&mut self, start: Span, target: LValue) -> Result<Stmt> {
        if let Some(op) = self.eat_compound_op() {
            let value = self.expr()?;
            self.expect(P::Semi)?;
            return Ok(Stmt::CompoundAssign(CompoundAssignStmt {
                target,
                op,
                value,
                span: start,
            }));
        }
        self.expect(P::Eq)?;
        let value = self.expr()?;
        self.expect(P::Semi)?;
        Ok(Stmt::Assign(AssignStmt {
            target,
            value,
            span: start,
        }))
    }

    fn assign(&mut self, start: Span, callee: Path, path: Vec<Accessor>) -> Result<Stmt> {
        if !callee.is_single() {
            return Err(self.err(start, "only a variable can be assigned to"));
        }
        let name = callee.last().clone();
        self.expect(P::Eq)?;
        let value = self.expr()?;
        self.expect(P::Semi)?;
        Ok(Stmt::Assign(AssignStmt {
            target: LValue {
                name,
                path,
                span: start,
            },
            value,
            span: start,
        }))
    }

    fn args(&mut self) -> Result<Vec<Expr>> {
        self.expect(P::LParen)?;
        let mut args = Vec::new();
        if !self.at_punct(P::RParen) {
            loop {
                args.push(self.expr()?);
                if !self.eat(P::Comma) {
                    break;
                }
            }
        }
        self.expect(P::RParen)?;
        Ok(args)
    }

    /// The arguments of an explicit macro call, after its `!`.
    ///
    /// Parenthesized and bracketed argument lists hold expressions; a trailing
    /// `{ … }` after either is the block argument of an `expr`/block macro. A
    /// call written `name! { … }` has that block as its only argument. The
    /// boolean says whether the call carried a block, so the caller knows
    /// whether a closing semicolon is optional.
    fn macro_args(&mut self, allow_block: bool) -> Result<(Vec<MacroArg>, bool)> {
        if self.at_punct(P::LBrace) && allow_block {
            let body = self.block()?;
            return Ok((vec![MacroArg::Block(body)], true));
        }
        let mut args = if self.eat(P::LParen) {
            self.macro_expr_args(P::RParen)?
        } else if self.eat(P::LBracket) {
            self.macro_expr_args(P::RBracket)?
        } else {
            return Err(self
                .err(
                    self.span(),
                    "expected the arguments of a macro call after `!`",
                )
                .note("write `name!(…)`, `name![…]` or `name! { … }`"));
        };
        let mut block = false;
        if allow_block && self.at_punct(P::LBrace) {
            args.push(MacroArg::Block(self.block()?));
            block = true;
        }
        Ok((args, block))
    }

    /// Comma-separated macro arguments up to `close`, which is consumed.
    fn macro_expr_args(&mut self, close: P) -> Result<Vec<MacroArg>> {
        let mut args = Vec::new();
        if !self.at_punct(close) {
            loop {
                args.push(MacroArg::Expr(self.expr()?));
                if !self.eat(P::Comma) {
                    break;
                }
            }
        }
        self.expect(close)?;
        Ok(args)
    }

    // -- expressions ------------------------------------------------------

    fn literal(&mut self, what: &str) -> Result<Literal> {
        let span = self.span();
        let kind = match self.peek().clone() {
            Tok::Number(text) => {
                self.bump();
                LiteralKind::Number(text)
            }
            Tok::Str(text) => {
                self.bump();
                LiteralKind::Str(text)
            }
            Tok::Punct(P::Minus) => {
                self.bump();
                match self.peek().clone() {
                    Tok::Number(text) => {
                        self.bump();
                        LiteralKind::Number(format!("-{text}"))
                    }
                    other => {
                        return Err(self.expected(&format!(
                            "{what}, found `-` followed by {}",
                            other.describe()
                        )))
                    }
                }
            }
            Tok::Kw(Kw::True) => {
                self.bump();
                LiteralKind::Bool(true)
            }
            Tok::Kw(Kw::False) => {
                self.bump();
                LiteralKind::Bool(false)
            }
            other => return Err(self.expected(&format!("{what}, found {}", other.describe()))),
        };
        Ok(Literal { kind, span })
    }

    fn expr(&mut self) -> Result<Expr> {
        self.or()
    }

    fn or(&mut self) -> Result<Expr> {
        let mut lhs = self.and()?;
        while self.at_punct(P::OrOr) {
            let span = self.bump().span;
            let rhs = self.and()?;
            lhs = Expr::Binary {
                op: BinOp::Or,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
                span,
            };
        }
        Ok(lhs)
    }

    fn and(&mut self) -> Result<Expr> {
        let mut lhs = self.comparison()?;
        while self.at_punct(P::AndAnd) {
            let span = self.bump().span;
            let rhs = self.comparison()?;
            lhs = Expr::Binary {
                op: BinOp::And,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
                span,
            };
        }
        Ok(lhs)
    }

    fn comparison(&mut self) -> Result<Expr> {
        let lhs = self.sum()?;
        let op = match self.peek() {
            Tok::Punct(P::EqEq) => BinOp::Eq,
            Tok::Punct(P::NotEq) => BinOp::Ne,
            Tok::Punct(P::Lt) => BinOp::Lt,
            Tok::Punct(P::Le) => BinOp::Le,
            Tok::Punct(P::Gt) => BinOp::Gt,
            Tok::Punct(P::Ge) => BinOp::Ge,
            _ => return Ok(lhs),
        };
        let span = self.bump().span;
        let rhs = self.sum()?;
        if matches!(
            self.peek(),
            Tok::Punct(P::EqEq | P::NotEq | P::Lt | P::Le | P::Gt | P::Ge)
        ) {
            return Err(self
                .err(self.span(), "comparison operators do not chain")
                .note("write `a < b && b < c` instead of `a < b < c`"));
        }
        Ok(Expr::Binary {
            op,
            lhs: Box::new(lhs),
            rhs: Box::new(rhs),
            span,
        })
    }

    fn sum(&mut self) -> Result<Expr> {
        let mut lhs = self.product()?;
        loop {
            let op = match self.peek() {
                Tok::Punct(P::Plus) => BinOp::Add,
                Tok::Punct(P::Minus) => BinOp::Sub,
                _ => return Ok(lhs),
            };
            let span = self.bump().span;
            let rhs = self.product()?;
            lhs = Expr::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
                span,
            };
        }
    }

    fn product(&mut self) -> Result<Expr> {
        let mut lhs = self.unary()?;
        loop {
            let op = match self.peek() {
                Tok::Punct(P::Star) => BinOp::Mul,
                Tok::Punct(P::Slash) => BinOp::Div,
                Tok::Punct(P::Percent) => BinOp::Rem,
                _ => return Ok(lhs),
            };
            let span = self.bump().span;
            let rhs = self.unary()?;
            lhs = Expr::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
                span,
            };
        }
    }

    fn unary(&mut self) -> Result<Expr> {
        let span = self.span();
        if self.at_punct(P::Bang) {
            self.bump();
            let operand = self.unary()?;
            return Ok(Expr::Unary {
                op: UnOp::Not,
                operand: Box::new(operand),
                span,
            });
        }
        if self.at_punct(P::Minus) {
            self.bump();
            // A `-` directly before a number is part of the literal, so `-2.5`
            // reaches the project spelled the way it was written.
            if let Tok::Number(text) = self.peek().clone() {
                self.bump();
                let end = self.span();
                return Ok(Expr::Number {
                    text: format!("-{text}"),
                    span: Span::new(span.pos, end.pos.col.saturating_sub(span.pos.col) + end.len),
                });
            }
            let operand = self.unary()?;
            return Ok(Expr::Unary {
                op: UnOp::Neg,
                operand: Box::new(operand),
                span,
            });
        }
        self.postfix()
    }

    fn postfix(&mut self) -> Result<Expr> {
        let mut expr = self.primary()?;
        loop {
            if self.at_punct(P::LBracket) {
                let span = self.bump().span;
                let index = self.expr()?;
                self.expect(P::RBracket)?;
                expr = Expr::Index {
                    list: Box::new(expr),
                    index: Box::new(index),
                    span,
                };
            } else if self.at_punct(P::Dot) {
                let span = self.bump().span;
                let name = self.expect_ident("a field or method name")?;
                if self.at_punct(P::LParen) {
                    let args = self.args()?;
                    expr = Expr::Method {
                        receiver: Box::new(expr),
                        name,
                        args,
                        span,
                    };
                } else {
                    expr = Expr::Field {
                        base: Box::new(expr),
                        name,
                        span,
                    };
                }
            } else {
                break;
            }
        }
        Ok(expr)
    }

    /// The `[…]` and `.field` accessors after a name in an assignment target.
    fn accessors(&mut self) -> Result<Vec<Accessor>> {
        let mut path = Vec::new();
        loop {
            if self.at_punct(P::LBracket) {
                self.bump();
                let index = self.expr()?;
                self.expect(P::RBracket)?;
                path.push(Accessor::Index(Box::new(index)));
            } else if self.at_punct(P::Dot) {
                self.bump();
                path.push(Accessor::Field(self.expect_ident("a field name")?));
            } else {
                break;
            }
        }
        Ok(path)
    }

    fn primary(&mut self) -> Result<Expr> {
        let span = self.span();
        match self.peek().clone() {
            Tok::Number(text) => {
                self.bump();
                Ok(Expr::Number { text, span })
            }
            Tok::Str(text) => {
                self.bump();
                Ok(Expr::Str { text, span })
            }
            Tok::Kw(Kw::True) => {
                self.bump();
                Ok(Expr::Bool { value: true, span })
            }
            Tok::Kw(Kw::False) => {
                self.bump();
                Ok(Expr::Bool { value: false, span })
            }
            Tok::Param(name) => {
                self.bump();
                Ok(Expr::Param(Ident::new(name, span)))
            }
            Tok::Interp(parts) => {
                self.bump();
                let mut out = Vec::new();
                for part in parts {
                    match part {
                        LexPart::Text(text) => out.push(InterpPart::Text(text)),
                        LexPart::Hole(tokens) => {
                            let hole = self.sub_parse(&tokens)?;
                            out.push(InterpPart::Hole(hole));
                        }
                    }
                }
                Ok(Expr::Interpolated { parts: out, span })
            }
            Tok::Punct(P::LParen) => {
                self.bump();
                let expr = self.expr()?;
                self.expect(P::RParen)?;
                Ok(expr)
            }
            Tok::Punct(P::LBracket) => {
                self.bump();
                let mut items = Vec::new();
                if !self.at_punct(P::RBracket) {
                    loop {
                        items.push(self.struct_value()?);
                        if !self.eat(P::Comma) {
                            break;
                        }
                    }
                }
                self.expect(P::RBracket)?;
                Ok(Expr::List { items, span })
            }
            Tok::Kw(Kw::Map) if self.at_punct_n(1, P::LBrace) => {
                self.bump();
                self.bump();
                let mut entries = Vec::new();
                while !self.at_punct(P::RBrace) {
                    let key = self.expr()?;
                    self.expect(P::Colon)?;
                    let value = self.struct_value()?;
                    entries.push((key, value));
                    if !self.eat(P::Comma) {
                        break;
                    }
                }
                self.expect(P::RBrace)?;
                Ok(Expr::Map { entries, span })
            }
            Tok::Ident(_) => {
                let mut segments = vec![self.expect_ident("an expression")?];
                while self.at_punct(P::ColonColon) {
                    self.bump();
                    segments.push(self.expect_segment()?);
                }
                let path = Path { span, segments };
                if self.at_punct(P::Bang) {
                    if !path.is_single() {
                        return Err(self
                            .err(
                                path.span,
                                "macros are called by name, not through a module path",
                            )
                            .note(
                                "import the macro with `use module::{name};` and write `name!(…)`",
                            ));
                    }
                    self.bump();
                    let (args, _) = self.macro_args(false)?;
                    return Ok(Expr::Macro(MacroCall {
                        name: path.last().clone(),
                        args,
                        span,
                    }));
                }
                if self.at_punct(P::LParen) {
                    let args = self.args()?;
                    Ok(Expr::Call(CallExpr {
                        callee: path,
                        args,
                        span,
                    }))
                } else {
                    Ok(Expr::Name(path))
                }
            }
            // `sound::volume()`: the module name is a declaration keyword, and
            // the `::` is what says a path is meant.
            Tok::Kw(kw) if self.at_punct_n(1, P::ColonColon) => {
                let token = self.bump();
                let mut segments = vec![Ident::new(kw.text(), token.span)];
                while self.at_punct(P::ColonColon) {
                    self.bump();
                    segments.push(self.expect_segment()?);
                }
                let path = Path { span, segments };
                if self.at_punct(P::LParen) {
                    let args = self.args()?;
                    Ok(Expr::Call(CallExpr {
                        callee: path,
                        args,
                        span,
                    }))
                } else {
                    Ok(Expr::Name(path))
                }
            }
            // `num(x)` and `str(x)`: the two free conversions. They are spelled
            // with a type keyword, so only a call can be meant — `num` on its own
            // is a type, and there is no expression `num`.
            Tok::Kw(kw @ (Kw::Num | Kw::Str)) if self.at_punct_n(1, P::LParen) => {
                let token = self.bump();
                let args = self.args()?;
                Ok(Expr::Call(CallExpr {
                    callee: Path {
                        span,
                        segments: vec![Ident::new(kw.text(), token.span)],
                    },
                    args,
                    span,
                }))
            }
            other => Err(self.expected(&format!("an expression, found {}", other.describe()))),
        }
    }

    /// Parse an expression from a nested token slice, as an interpolation hole.
    fn sub_parse(&self, tokens: &[Token]) -> Result<Expr> {
        let mut sub = Parser {
            src: self.src,
            toks: tokens.to_vec(),
            at: 0,
        };
        if sub.toks.is_empty() {
            return Err(self.err(self.span(), "empty `{}` in an interpolated string"));
        }
        let expr = sub.expr()?;
        if !matches!(sub.peek(), Tok::Eof) {
            let what = sub.peek().describe();
            return Err(self.err(
                sub.span(),
                format!("unexpected {what} in an interpolation hole"),
            ));
        }
        Ok(expr)
    }

    /// A top-level `let` initializer: an expression, a list literal, or a struct
    /// literal. The lowerer evaluates it in the generated green-flag bootstrap.
    fn initializer(&mut self) -> Result<Initializer> {
        if self.at_punct(P::LBracket) {
            self.bump();
            let mut items = Vec::new();
            if !self.at_punct(P::RBracket) {
                loop {
                    items.push(self.struct_value()?);
                    if !self.eat(P::Comma) {
                        break;
                    }
                }
            }
            self.expect(P::RBracket)?;
            return Ok(Initializer::Items(items));
        }
        if matches!(self.peek(), Tok::Ident(_)) && self.at_punct_n(1, P::LBrace) {
            let name = self.expect_ident("a struct name")?;
            return Ok(Initializer::Fields(name, self.struct_fields()?));
        }
        Ok(Initializer::Value(self.expr()?))
    }

    /// The `{ field: value, … }` of a struct literal, after the struct's name.
    fn struct_fields(&mut self) -> Result<Vec<(Ident, Expr)>> {
        self.expect(P::LBrace)?;
        let mut fields = Vec::new();
        while !self.at_punct(P::RBrace) {
            let name = self.expect_ident("a field name")?;
            self.expect(P::Colon)?;
            let value = self.struct_value()?;
            if fields
                .iter()
                .any(|(f, _): &(Ident, Expr)| f.name == name.name)
            {
                return Err(self.err(name.span, format!("`{}` is given twice", name.name)));
            }
            fields.push((name, value));
            if !self.eat(P::Comma) {
                break;
            }
        }
        self.expect(P::RBrace)?;
        Ok(fields)
    }

    /// `Point { x: 0, y: 0 }`, in the positions where a struct literal is the
    /// only thing that could be meant: a declaration's initializer and a field
    /// of another struct literal.
    ///
    /// It is not parsed in expression position on purpose: `if ready { … }`
    /// ends a condition with a name, and `ready {` must not become a literal.
    fn struct_literal(&mut self) -> Result<Expr> {
        let span = self.span();
        let name = self.expect_ident("a struct name")?;
        let fields = self.struct_fields()?;
        Ok(Expr::Struct { name, fields, span })
    }

    /// A field value: a nested struct literal, or an expression.
    fn struct_value(&mut self) -> Result<Expr> {
        if matches!(self.peek(), Tok::Ident(_)) && self.at_punct_n(1, P::LBrace) {
            return self.struct_literal();
        }
        self.expr()
    }
}
