use crate::ast::*;
use crate::lexer::{Lexer, Token, TokenKind};
use crate::span::{Diagnostic, ErrorKind, Result, Span};

pub struct Parser {
    tokens: Vec<Token>,
    pos: usize,
}

impl Parser {
    pub fn parse_str(src: &str) -> Result<Document> {
        let tokens = Lexer::tokenize(src)?;
        let mut parser = Self { tokens, pos: 0 };
        parser.parse_document()
    }

    pub fn parse_expr_str(src: &str) -> Result<Expr> {
        let tokens = Lexer::tokenize(src)?;
        let mut parser = Self { tokens, pos: 0 };
        parser.skip_newlines();
        let expr = parser.parse_expr()?;
        parser.skip_newlines();
        if !parser.is_eof() {
            return Err(parser.err_here("unexpected trailing tokens"));
        }
        Ok(expr)
    }

    fn peek(&self) -> &Token {
        &self.tokens[self.pos.min(self.tokens.len() - 1)]
    }

    fn peek_at(&self, offset: usize) -> &Token {
        &self.tokens[(self.pos + offset).min(self.tokens.len() - 1)]
    }

    fn is_eof(&self) -> bool {
        self.peek().kind == TokenKind::Eof
    }

    fn bump(&mut self) -> Token {
        let tok = self.peek().clone();
        if self.pos + 1 < self.tokens.len() {
            self.pos += 1;
        }
        tok
    }

    fn skip_newlines(&mut self) {
        while self.peek().kind == TokenKind::Newline {
            self.bump();
        }
    }

    fn expect(&mut self, expected: TokenKind, label: &str) -> Result<Token> {
        if self.peek().kind == expected {
            Ok(self.bump())
        } else {
            Err(self.err_here(&format!("expected {}, found {:?}", label, self.peek().kind)))
        }
    }

    fn err_here(&self, msg: &str) -> Diagnostic {
        Diagnostic::new(ErrorKind::Parse, msg, Some(self.peek().span))
    }

    fn parse_document(&mut self) -> Result<Document> {
        let mut tags = Vec::new();
        let mut items = Vec::new();

        self.skip_newlines();
        while self.peek().kind == TokenKind::At {
            tags.push(self.parse_metadata_tag()?);
            self.skip_newlines();
        }

        while !self.is_eof() {
            if self.peek().kind == TokenKind::At {
                return Err(self
                    .err_here("metadata tags (`@...`) must appear at the top of the file")
                    .with_help("move all `@schema`, `@version`, and other metadata tags above declarations and sections"));
            }
            items.push(self.parse_item()?);
            self.skip_newlines();
        }

        Ok(Document { tags, items })
    }

    fn parse_metadata_tag(&mut self) -> Result<MetadataTag> {
        let at = self.expect(TokenKind::At, "'@'")?;
        let (name, mut end_span) = self.parse_ident()?;
        let mut args = Vec::new();
        if self.peek().kind == TokenKind::LParen {
            self.bump();
            self.skip_newlines();
            while self.peek().kind != TokenKind::RParen && !self.is_eof() {
                args.push(self.parse_expr()?);
                self.skip_newlines();
                if self.peek().kind == TokenKind::Comma {
                    self.bump();
                    self.skip_newlines();
                } else {
                    break;
                }
            }
            let close = self.expect(TokenKind::RParen, "')'")?;
            end_span = close.span;
        }
        Ok(MetadataTag {
            name,
            args,
            span: at.span.merge(end_span),
        })
    }

    fn parse_item(&mut self) -> Result<Item> {
        match self.peek().kind {
            TokenKind::Let => self.parse_let_item(),
            TokenKind::Fn if !matches!(self.peek_at(1).kind, TokenKind::Eq | TokenKind::Dot | TokenKind::Colon) => {
                self.parse_fn_decl()
            }
            TokenKind::Import if !matches!(self.peek_at(1).kind, TokenKind::Eq | TokenKind::Dot | TokenKind::Colon) => {
                self.parse_import_item()
            }
            TokenKind::Newtype if !matches!(self.peek_at(1).kind, TokenKind::Eq | TokenKind::Dot | TokenKind::Colon) => {
                self.parse_newtype_item()
            }
            TokenKind::Type if !matches!(self.peek_at(1).kind, TokenKind::Eq | TokenKind::Dot | TokenKind::Colon) => {
                self.parse_type_alias_item()
            }
            TokenKind::Struct if !matches!(self.peek_at(1).kind, TokenKind::Eq | TokenKind::Dot | TokenKind::Colon) => {
                self.parse_struct_decl()
            }
            TokenKind::Enum if !matches!(self.peek_at(1).kind, TokenKind::Eq | TokenKind::Dot | TokenKind::Colon) => {
                self.parse_enum_decl()
            }
            TokenKind::LBracket => self.parse_section(false),
            TokenKind::DoubleLBrack => self.parse_section(true),
            _ => self.parse_field_item(),
        }
    }

    fn parse_let_item(&mut self) -> Result<Item> {
        let kw = self.expect(TokenKind::Let, "'let'")?;
        let (name, _) = self.parse_ident()?;
        let ty = if self.peek().kind == TokenKind::Colon {
            self.bump();
            Some(self.parse_type_expr()?)
        } else {
            None
        };
        self.expect(TokenKind::Eq, "'='")?;
        self.skip_newlines();
        let value = self.parse_expr()?;
        let span = kw.span.merge(value.span);
        Ok(Item::Let {
            name,
            ty,
            value,
            span,
        })
    }

    fn parse_fn_decl(&mut self) -> Result<Item> {
        let kw = self.expect(TokenKind::Fn, "'fn'")?;
        let (name, _) = self.parse_ident()?;
        let type_params = if self.peek().kind == TokenKind::Lt {
            self.skip_type_param_list()?
        } else {
            Vec::new()
        };
        let params = self.parse_typed_params()?;
        self.expect(TokenKind::Arrow, "'->' followed by return type")
            .map_err(|e| e.with_help("function declarations require explicit return types, e.g. `fn add(a: Int, b: Int) -> Int = a + b`"))?;
        let ret_ty = self.parse_type_expr()?;
        if self.peek().kind == TokenKind::Eq || self.peek().kind == TokenKind::FatArrow {
            self.bump();
            self.skip_newlines();
            let body = self.parse_expr()?;
            let span = kw.span.merge(body.span);
            return Ok(Item::FnDecl {
                name,
                type_params,
                params,
                ret_ty,
                body,
                span,
            });
        }
        if self.peek().kind == TokenKind::LBrace {
            let body = self.parse_brace_block_or_record()?;
            let span = kw.span.merge(body.span);
            return Ok(Item::FnDecl {
                name,
                type_params,
                params,
                ret_ty,
                body,
                span,
            });
        }
        Err(self.err_here("expected '=', '=>', or '{' after function return type"))
    }

    fn skip_type_param_list(&mut self) -> Result<Vec<String>> {
        self.expect(TokenKind::Lt, "'<'")?;
        let mut names = Vec::new();
        while self.peek().kind != TokenKind::Gt && !self.is_eof() {
            let (n, _) = self.parse_ident()?;
            names.push(n);
            if self.peek().kind == TokenKind::Comma {
                self.bump();
            } else {
                break;
            }
        }
        self.expect(TokenKind::Gt, "'>'")?;
        Ok(names)
    }

    fn parse_typed_params(&mut self) -> Result<Vec<Param>> {
        self.expect(TokenKind::LParen, "'(' for typed parameter list")
            .map_err(|e| e.with_help("function parameters require explicit types: `fn add(x: Int) -> Int = ...`"))?;
        let params = self.parse_typed_params_until(TokenKind::RParen)?;
        self.expect(TokenKind::RParen, "')'")?;
        Ok(params)
    }

    fn parse_typed_params_until(&mut self, end_tok: TokenKind) -> Result<Vec<Param>> {
        self.skip_newlines();
        let mut params = Vec::new();
        while self.peek().kind != end_tok && !self.is_eof() {
            if self.peek().kind == TokenKind::LBrace {
                let open = self.bump();
                self.skip_newlines();
                let mut fields = Vec::new();
                while self.peek().kind != TokenKind::RBrace && !self.is_eof() {
                    let (fname, _) = self.parse_ident()?;
                    self.expect(TokenKind::Colon, "':' and field type")
                        .map_err(|e| e.with_help(format!("record parameter field `{}` requires an explicit type annotation, e.g. `{}: NixPkgs`", fname, fname)))?;
                    let fty = self.parse_type_expr()?;
                    fields.push((fname, fty));
                    self.skip_newlines();
                    if self.peek().kind == TokenKind::Comma {
                        self.bump();
                        self.skip_newlines();
                    } else {
                        break;
                    }
                }
                let close = self.expect(TokenKind::RBrace, "'}'")?;
                params.push(Param::Record {
                    fields,
                    span: open.span.merge(close.span),
                });
            } else {
                let (name, start_span) = self.parse_ident()?;
                self.expect(TokenKind::Colon, "':' and parameter type")
                    .map_err(|e| e.with_help(format!("parameter `{}` requires an explicit type annotation, e.g. `{}: Int`", name, name)))?;
                let ty = if end_tok == TokenKind::Pipe {
                    self.parse_param_type_no_trailing_pipe()?
                } else {
                    self.parse_type_expr()?
                };
                let span = start_span.merge(ty.span());
                params.push(Param::Ident { name, ty, span });
            }
            self.skip_newlines();
            if self.peek().kind == TokenKind::Comma {
                self.bump();
                self.skip_newlines();
            } else {
                break;
            }
        }
        Ok(params)
    }

    fn parse_import_item(&mut self) -> Result<Item> {
        let kw = self.expect(TokenKind::Import, "'import'")?;
        if self.peek().kind == TokenKind::Star {
            return Err(self
                .err_here("wildcard (`*`) imports are not allowed in USL")
                .with_help("list each imported item explicitly: `import { foo, bar } from \"./module.usl\"`"));
        }
        if matches!(self.peek().kind, TokenKind::Str(_)) {
            return Err(self
                .err_here("bare module imports are not allowed; list each item being imported")
                .with_help("use explicit named imports: `import { foo, bar } from \"./module.usl\"`"));
        }
        self.expect(TokenKind::LBrace, "'{' to list imported items")
            .map_err(|e| e.with_help("use explicit named imports: `import { foo, bar as baz } from \"./module.usl\"`"))?;
        self.skip_newlines();
        let mut items = Vec::new();
        while self.peek().kind != TokenKind::RBrace && !self.is_eof() {
            if self.peek().kind == TokenKind::Star {
                return Err(self
                    .err_here("wildcard (`*`) imports are not allowed in USL")
                    .with_help("list each imported item explicitly inside `{ ... }`"));
            }
            let (name, start_span) = self.parse_ident()?;
            let (alias, end_span) = if self.peek().kind == TokenKind::As {
                self.bump();
                let (a, s) = self.parse_ident()?;
                (Some(a), s)
            } else {
                (None, start_span)
            };
            items.push(ImportSpec {
                name,
                alias,
                span: start_span.merge(end_span),
            });
            self.skip_newlines();
            if self.peek().kind == TokenKind::Comma {
                self.bump();
                self.skip_newlines();
            } else {
                break;
            }
        }
        if items.is_empty() {
            return Err(self.err_here("import list cannot be empty; list at least one item to import"));
        }
        self.expect(TokenKind::RBrace, "'}'")?;
        self.expect(TokenKind::From, "'from'")?;
        let (source, src_span) = self.parse_string_lit()?;
        Ok(Item::Import {
            items,
            source,
            span: kw.span.merge(src_span),
        })
    }

    fn parse_newtype_item(&mut self) -> Result<Item> {
        let kw = self.expect(TokenKind::Newtype, "'newtype'")?;
        let (name, _) = self.parse_ident()?;
        self.expect(TokenKind::Eq, "'='")?;
        let inner = self.parse_type_expr()?;
        let span = kw.span.merge(inner.span());
        Ok(Item::Newtype { name, inner, span })
    }

    fn parse_type_alias_item(&mut self) -> Result<Item> {
        let kw = self.expect(TokenKind::Type, "'type'")?;
        let (name, _) = self.parse_ident()?;
        let type_params = if self.peek().kind == TokenKind::Lt {
            self.skip_type_param_list()?
        } else {
            Vec::new()
        };
        self.expect(TokenKind::Eq, "'='")?;
        let ty = self.parse_type_expr()?;
        let span = kw.span.merge(ty.span());
        Ok(Item::TypeAlias {
            name,
            type_params,
            ty,
            span,
        })
    }

    fn parse_struct_decl(&mut self) -> Result<Item> {
        let kw = self.expect(TokenKind::Struct, "'struct'")?;
        let (name, _) = self.parse_ident()?;
        let type_params = if self.peek().kind == TokenKind::Lt {
            self.skip_type_param_list()?
        } else {
            Vec::new()
        };
        self.skip_newlines();
        self.expect(TokenKind::LBrace, "'{'")?;
        self.skip_newlines();
        let mut fields = Vec::new();
        while self.peek().kind != TokenKind::RBrace && !self.is_eof() {
            let fname = self.parse_key_segment()?;
            let optional = if self.peek().kind == TokenKind::Question {
                self.bump();
                true
            } else {
                false
            };
            self.expect(TokenKind::Colon, "':'")?;
            let fty = self.parse_type_expr()?;
            fields.push((fname, fty, optional));
            self.skip_newlines();
            if self.peek().kind == TokenKind::Comma {
                self.bump();
                self.skip_newlines();
            }
        }
        let close = self.expect(TokenKind::RBrace, "'}'")?;
        Ok(Item::StructDecl {
            name,
            type_params,
            fields,
            span: kw.span.merge(close.span),
        })
    }

    fn parse_enum_decl(&mut self) -> Result<Item> {
        let kw = self.expect(TokenKind::Enum, "'enum'")?;
        let (name, _) = self.parse_ident()?;
        self.skip_newlines();
        self.expect(TokenKind::LBrace, "'{'")?;
        self.skip_newlines();
        let mut variants = Vec::new();
        while self.peek().kind != TokenKind::RBrace && !self.is_eof() {
            let (vname, vstart) = self.parse_ident()?;
            let (payload, vend) = if self.peek().kind == TokenKind::LParen {
                self.bump();
                self.skip_newlines();
                let mut tys = Vec::new();
                while self.peek().kind != TokenKind::RParen && !self.is_eof() {
                    tys.push(self.parse_type_expr()?);
                    self.skip_newlines();
                    if self.peek().kind == TokenKind::Comma {
                        self.bump();
                        self.skip_newlines();
                    } else {
                        break;
                    }
                }
                let close = self.expect(TokenKind::RParen, "')'")?;
                (EnumVariantPayload::Tuple(tys), close.span)
            } else if self.peek().kind == TokenKind::LBrace {
                self.bump();
                self.skip_newlines();
                let mut fields = Vec::new();
                while self.peek().kind != TokenKind::RBrace && !self.is_eof() {
                    let fname = self.parse_key_segment()?;
                    self.expect(TokenKind::Colon, "':'")?;
                    let fty = self.parse_type_expr()?;
                    fields.push((fname, fty));
                    self.skip_newlines();
                    if self.peek().kind == TokenKind::Comma {
                        self.bump();
                        self.skip_newlines();
                    }
                }
                let close = self.expect(TokenKind::RBrace, "'}'")?;
                (EnumVariantPayload::Struct(fields), close.span)
            } else {
                (EnumVariantPayload::Unit, vstart)
            };
            variants.push(EnumVariantDecl {
                name: vname,
                payload,
                span: vstart.merge(vend),
            });
            self.skip_newlines();
            if self.peek().kind == TokenKind::Comma {
                self.bump();
                self.skip_newlines();
            }
        }
        let close = self.expect(TokenKind::RBrace, "'}'")?;
        Ok(Item::EnumDecl {
            name,
            variants,
            span: kw.span.merge(close.span),
        })
    }

    fn parse_section(&mut self, is_array: bool) -> Result<Item> {
        let open = if is_array {
            self.expect(TokenKind::DoubleLBrack, "'[['")?
        } else {
            self.expect(TokenKind::LBracket, "'['")?
        };
        let path = self.parse_key_path()?;
        let close = if is_array {
            self.expect(TokenKind::DoubleRBrack, "']]'")?
        } else {
            self.expect(TokenKind::RBracket, "']'")?
        };
        let mut end_span = close.span;
        let ty = if self.peek().kind == TokenKind::Colon {
            self.bump();
            let ann = self.parse_type_expr()?;
            end_span = ann.span();
            Some(ann)
        } else {
            None
        };
        Ok(Item::Section {
            path,
            is_array,
            ty,
            span: open.span.merge(end_span),
        })
    }

    fn parse_field_item(&mut self) -> Result<Item> {
        let start = self.peek().span;
        let path = self.parse_key_path()?;
        let ty = if self.peek().kind == TokenKind::Colon {
            self.bump();
            Some(self.parse_type_expr()?)
        } else {
            None
        };
        self.expect(TokenKind::Eq, "'='")?;
        self.skip_newlines();
        let value = self.parse_expr()?;
        let span = start.merge(value.span);
        Ok(Item::Field {
            path,
            ty,
            value,
            span,
        })
    }

    fn parse_key_path(&mut self) -> Result<Vec<String>> {
        let mut parts = Vec::new();
        parts.push(self.parse_key_segment()?);
        while self.peek().kind == TokenKind::Dot {
            self.bump();
            parts.push(self.parse_key_segment()?);
        }
        Ok(parts)
    }

    fn parse_key_segment(&mut self) -> Result<String> {
        let mut seg = match &self.peek().kind {
            TokenKind::Ident(s) => {
                let s = s.clone();
                self.bump();
                s
            }
            TokenKind::Str(s) => {
                let s = s.clone();
                self.bump();
                return Ok(s);
            }
            TokenKind::Type => {
                self.bump();
                "type".into()
            }
            TokenKind::In => {
                self.bump();
                "in".into()
            }
            TokenKind::As => {
                self.bump();
                "as".into()
            }
            TokenKind::From => {
                self.bump();
                "from".into()
            }
            TokenKind::Match => {
                self.bump();
                "match".into()
            }
            TokenKind::Import => {
                self.bump();
                "import".into()
            }
            TokenKind::Fn => {
                self.bump();
                "fn".into()
            }
            TokenKind::Newtype => {
                self.bump();
                "newtype".into()
            }
            TokenKind::Struct => {
                self.bump();
                "struct".into()
            }
            TokenKind::Enum => {
                self.bump();
                "enum".into()
            }
            _ => return Err(self.err_here("expected field or section name")),
        };
        // Allow TOML-style hyphenated keys like `build-system`, `requires-python`, `X-Served-By`
        while self.peek().kind == TokenKind::Minus {
            if let TokenKind::Ident(next) = &self.peek_at(1).kind {
                let next = next.clone();
                self.bump(); // '-'
                self.bump(); // ident
                seg.push('-');
                seg.push_str(&next);
            } else {
                break;
            }
        }
        Ok(seg)
    }

    fn parse_ident(&mut self) -> Result<(String, Span)> {
        match &self.peek().kind {
            TokenKind::Ident(s) => {
                let name = s.clone();
                let tok = self.bump();
                Ok((name, tok.span))
            }
            _ => Err(self.err_here(&format!("expected identifier, found {:?}", self.peek().kind))),
        }
    }

    fn parse_string_lit(&mut self) -> Result<(String, Span)> {
        match &self.peek().kind {
            TokenKind::Str(s) => {
                let val = s.clone();
                let tok = self.bump();
                Ok((val, tok.span))
            }
            _ => Err(self.err_here(&format!(
                "expected string literal, found {:?}",
                self.peek().kind
            ))),
        }
    }

    // ---- Type Expressions ----

    fn parse_type_expr(&mut self) -> Result<TypeExpr> {
        // Check for parenthesized multi-parameter or named function type:
        // `(in1: Int, in2: Int) -> Output` or `({ self: Any, nixpkgs: Any }) -> Any`
        if self.peek().kind == TokenKind::LParen {
            let saved = self.pos;
            if let Ok(fn_ty) = self.try_parse_paren_fn_type() {
                return Ok(fn_ty);
            }
            self.pos = saved;
        }
        let mut left = self.parse_type_union()?;
        if self.peek().kind == TokenKind::Arrow {
            self.bump();
            let ret = self.parse_type_expr()?;
            let span = left.span().merge(ret.span());
            left = TypeExpr::Fn {
                params: vec![FnTypeParam::Unnamed(left)],
                ret: Box::new(ret),
                span,
            };
        }
        Ok(left)
    }

    fn try_parse_paren_fn_type(&mut self) -> Result<TypeExpr> {
        let open = self.expect(TokenKind::LParen, "'('")?;
        self.skip_newlines();
        let mut params = Vec::new();
        while self.peek().kind != TokenKind::RParen && !self.is_eof() {
            if self.peek().kind == TokenKind::LBrace {
                // Record destructuring param `{ self: Any, nixpkgs: Any }`
                self.bump();
                self.skip_newlines();
                let mut fields = Vec::new();
                while self.peek().kind != TokenKind::RBrace && !self.is_eof() {
                    let (fname, _) = self.parse_ident()?;
                    self.expect(TokenKind::Colon, "':'")?;
                    let fty = self.parse_type_expr()?;
                    fields.push((fname, fty));
                    self.skip_newlines();
                    if self.peek().kind == TokenKind::Comma {
                        self.bump();
                        self.skip_newlines();
                    } else {
                        break;
                    }
                }
                self.expect(TokenKind::RBrace, "'}'")?;
                params.push(FnTypeParam::Record(fields));
            } else if matches!(self.peek().kind, TokenKind::Ident(_))
                && self.peek_at(1).kind == TokenKind::Colon
            {
                let (pname, _) = self.parse_ident()?;
                self.bump(); // ':'
                let pty = self.parse_type_expr()?;
                params.push(FnTypeParam::Named {
                    name: pname,
                    ty: pty,
                });
            } else {
                let pty = self.parse_type_expr()?;
                params.push(FnTypeParam::Unnamed(pty));
            }
            self.skip_newlines();
            if self.peek().kind == TokenKind::Comma {
                self.bump();
                self.skip_newlines();
            } else {
                break;
            }
        }
        self.expect(TokenKind::RParen, "')'")?;
        self.expect(TokenKind::Arrow, "'->'")?;
        let ret = self.parse_type_expr()?;
        let span = open.span.merge(ret.span());
        Ok(TypeExpr::Fn {
            params,
            ret: Box::new(ret),
            span,
        })
    }

    /// Inside `|x: T| -> R`, a `|` followed by `->` (or `,` / newline / `{`) closes the parameter list
    /// rather than starting a union type variant.
    fn parse_param_type_no_trailing_pipe(&mut self) -> Result<TypeExpr> {
        let first = self.parse_type_postfix()?;
        if self.peek().kind == TokenKind::Arrow {
            self.bump();
            let ret = self.parse_param_type_no_trailing_pipe()?;
            let span = first.span().merge(ret.span());
            return Ok(TypeExpr::Fn {
                params: vec![FnTypeParam::Unnamed(first)],
                ret: Box::new(ret),
                span,
            });
        }
        if self.peek().kind != TokenKind::Pipe
            || matches!(
                self.peek_at(1).kind,
                TokenKind::Arrow | TokenKind::Comma | TokenKind::Newline | TokenKind::LBrace
            )
        {
            return Ok(first);
        }
        let mut variants = vec![first];
        while self.peek().kind == TokenKind::Pipe
            && !matches!(
                self.peek_at(1).kind,
                TokenKind::Arrow | TokenKind::Comma | TokenKind::Newline | TokenKind::LBrace
            )
        {
            self.bump();
            variants.push(self.parse_type_postfix()?);
        }
        let span = variants
            .first()
            .unwrap()
            .span()
            .merge(variants.last().unwrap().span());
        Ok(TypeExpr::Union { variants, span })
    }

    fn parse_type_union(&mut self) -> Result<TypeExpr> {
        let first = self.parse_type_postfix()?;
        if self.peek().kind != TokenKind::Pipe {
            return Ok(first);
        }
        let mut variants = vec![first];
        while self.peek().kind == TokenKind::Pipe {
            self.bump();
            variants.push(self.parse_type_postfix()?);
        }
        let span = variants
            .first()
            .unwrap()
            .span()
            .merge(variants.last().unwrap().span());
        Ok(TypeExpr::Union { variants, span })
    }
    fn parse_type_postfix(&mut self) -> Result<TypeExpr> {
        let mut ty = self.parse_type_primary()?;
        while self.peek().kind == TokenKind::Question {
            let q = self.bump();
            let span = ty.span().merge(q.span);
            ty = TypeExpr::Optional {
                inner: Box::new(ty),
                span,
            };
        }
        Ok(ty)
    }

    fn parse_type_primary(&mut self) -> Result<TypeExpr> {
        match &self.peek().kind {
            TokenKind::Ident(name) => {
                let mut full_name = name.clone();
                let tok = self.bump();
                let mut span = tok.span;
                while self.peek().kind == TokenKind::Dot {
                    self.bump();
                    let (seg, seg_span) = self.parse_ident()?;
                    full_name.push('.');
                    full_name.push_str(&seg);
                    span = span.merge(seg_span);
                }
                let mut args = Vec::new();
                if self.peek().kind == TokenKind::Lt {
                    self.bump();
                    while self.peek().kind != TokenKind::Gt && !self.is_eof() {
                        args.push(self.parse_type_expr()?);
                        if self.peek().kind == TokenKind::Comma {
                            self.bump();
                        } else {
                            break;
                        }
                    }
                    let gt = self.expect(TokenKind::Gt, "'>'")?;
                    span = span.merge(gt.span);
                }
                Ok(TypeExpr::Named {
                    name: full_name,
                    args,
                    span,
                })
            }
            TokenKind::LBracket => {
                let open = self.bump();
                let elem = self.parse_type_expr()?;
                let close = self.expect(TokenKind::RBracket, "']'")?;
                Ok(TypeExpr::List {
                    elem: Box::new(elem),
                    span: open.span.merge(close.span),
                })
            }
            TokenKind::LBrace => {
                let open = self.bump();
                self.skip_newlines();
                let mut fields = Vec::new();
                while self.peek().kind != TokenKind::RBrace && !self.is_eof() {
                    let key = self.parse_key_segment()?;
                    let optional = if self.peek().kind == TokenKind::Question {
                        self.bump();
                        true
                    } else {
                        false
                    };
                    self.expect(TokenKind::Colon, "':'")?;
                    let ty = self.parse_type_expr()?;
                    fields.push((key, ty, optional));
                    self.skip_newlines();
                    if self.peek().kind == TokenKind::Comma {
                        self.bump();
                        self.skip_newlines();
                    }
                }
                let close = self.expect(TokenKind::RBrace, "'}'")?;
                Ok(TypeExpr::Record {
                    fields,
                    span: open.span.merge(close.span),
                })
            }
            TokenKind::LParen => {
                self.bump();
                let inner = self.parse_type_expr()?;
                self.expect(TokenKind::RParen, "')'")?;
                Ok(inner)
            }
            TokenKind::Str(s) => {
                let s = s.clone();
                let tok = self.bump();
                Ok(TypeExpr::Literal {
                    value: Literal::Str(s),
                    span: tok.span,
                })
            }
            TokenKind::Int(n) => {
                let n = *n;
                let tok = self.bump();
                Ok(TypeExpr::Literal {
                    value: Literal::Int(n),
                    span: tok.span,
                })
            }
            TokenKind::Bool(b) => {
                let b = *b;
                let tok = self.bump();
                Ok(TypeExpr::Literal {
                    value: Literal::Bool(b),
                    span: tok.span,
                })
            }
            TokenKind::Null => {
                let tok = self.bump();
                Ok(TypeExpr::Literal {
                    value: Literal::Null,
                    span: tok.span,
                })
            }
            _ => Err(self.err_here("expected type expression")),
        }
    }

    // ---- Expressions ----

    fn parse_expr(&mut self) -> Result<Expr> {
        match self.peek().kind {
            TokenKind::Let => {
                return Err(self
                    .err_here("`let ... in ...` is not used in USL; use a scoped `{ let x = ...; ... }` block instead")
                    .with_help("write `{ let pkg = ...; { usl = pkg, default = pkg } }` or `{ let pkg = ...; usl = pkg, default = pkg }`"));
            }
            TokenKind::Pipe | TokenKind::Or => self.parse_pipe_lambda(),
            TokenKind::Fn => self.parse_lambda(),
            TokenKind::If => self.parse_if(),
            TokenKind::Match => self.parse_match(),
            TokenKind::Import => {
                return Err(self
                    .err_here("inline `import \"...\"` expressions are not allowed; use top-level explicit imports")
                    .with_help("declare `import { item } from \"./module.usl\"` at the top of the file"));
            }
            _ => self.parse_pipe(),
        }
    }

    /// Ergonomic Rust-style typed lambda: `|x: Int, y: Int| -> Int { x + y }` or `|x: Int| -> Int => x + 1` or `|| -> String { "hi" }`.
    fn parse_pipe_lambda(&mut self) -> Result<Expr> {
        let (start, params) = if self.peek().kind == TokenKind::Or {
            let tok = self.bump();
            (tok.span, Vec::new())
        } else {
            let open = self.expect(TokenKind::Pipe, "'|'")?;
            let params = self.parse_typed_params_until(TokenKind::Pipe)?;
            self.expect(TokenKind::Pipe, "'|'")?;
            (open.span, params)
        };
        self.expect(TokenKind::Arrow, "'->' followed by return type")
            .map_err(|e| e.with_help("lambdas require an explicit return type: `|x: Int| -> Int { x + 1 }`"))?;
        let ret_ty = self.parse_type_expr()?;
        let body = if self.peek().kind == TokenKind::LBrace {
            self.parse_brace_block_or_record()?
        } else if self.peek().kind == TokenKind::FatArrow || self.peek().kind == TokenKind::Eq {
            self.bump();
            self.skip_newlines();
            self.parse_expr()?
        } else {
            self.skip_newlines();
            self.parse_expr()?
        };
        let span = start.merge(body.span);
        Ok(Expr::new(
            ExprKind::Lambda {
                params,
                ret_ty,
                body: Box::new(body),
            },
            span,
        ))
    }

    fn parse_lambda(&mut self) -> Result<Expr> {
        let start = self.expect(TokenKind::Fn, "'fn'")?.span;
        let params = self.parse_typed_params()?;
        self.expect(TokenKind::Arrow, "'->' followed by return type")
            .map_err(|e| e.with_help("lambdas require an explicit return type: `|x: Int| -> Int { x + 1 }`"))?;
        let ret_ty = self.parse_type_expr()?;
        let body = if self.peek().kind == TokenKind::LBrace {
            self.parse_brace_block_or_record()?
        } else if self.peek().kind == TokenKind::FatArrow || self.peek().kind == TokenKind::Eq {
            self.bump();
            self.skip_newlines();
            self.parse_expr()?
        } else {
            return Err(self.err_here("expected '{', '=>', or '=' after lambda return type"));
        };
        let span = start.merge(body.span);
        Ok(Expr::new(
            ExprKind::Lambda {
                params,
                ret_ty,
                body: Box::new(body),
            },
            span,
        ))
    }

    fn parse_if(&mut self) -> Result<Expr> {
        let start = self.expect(TokenKind::If, "'if'")?.span;
        self.skip_newlines();
        let cond = self.parse_expr()?;
        self.skip_newlines();
        self.expect(TokenKind::Then, "'then'")?;
        self.skip_newlines();
        let then_branch = self.parse_expr()?;
        self.skip_newlines();
        self.expect(TokenKind::Else, "'else'")?;
        self.skip_newlines();
        let else_branch = self.parse_expr()?;
        let span = start.merge(else_branch.span);
        Ok(Expr::new(
            ExprKind::If {
                cond: Box::new(cond),
                then_branch: Box::new(then_branch),
                else_branch: Box::new(else_branch),
            },
            span,
        ))
    }

    fn parse_match(&mut self) -> Result<Expr> {
        let start = self.expect(TokenKind::Match, "'match'")?.span;
        let scrutinee = self.parse_expr()?;
        self.skip_newlines();
        self.expect(TokenKind::LBrace, "'{'")?;
        self.skip_newlines();
        let mut arms = Vec::new();
        while self.peek().kind != TokenKind::RBrace && !self.is_eof() {
            let pat = self.parse_pattern()?;
            let guard = if self.peek().kind == TokenKind::If {
                self.bump();
                Some(self.parse_expr()?)
            } else {
                None
            };
            self.expect(TokenKind::FatArrow, "'=>'")?;
            self.skip_newlines();
            let body = self.parse_expr()?;
            let arm_span = pat.span().merge(body.span);
            arms.push(MatchArm {
                pattern: pat,
                guard,
                body,
                span: arm_span,
            });
            self.skip_newlines();
            if self.peek().kind == TokenKind::Comma {
                self.bump();
                self.skip_newlines();
            }
        }
        let close = self.expect(TokenKind::RBrace, "'}'")?;
        Ok(Expr::new(
            ExprKind::Match {
                scrutinee: Box::new(scrutinee),
                arms,
            },
            start.merge(close.span),
        ))
    }

    fn parse_pattern(&mut self) -> Result<Pattern> {
        let mut left = self.parse_pattern_atom()?;
        while self.peek().kind == TokenKind::Pipe {
            self.bump();
            let right = self.parse_pattern_atom()?;
            let span = left.span().merge(right.span());
            left = Pattern::Or {
                left: Box::new(left),
                right: Box::new(right),
                span,
            };
        }
        Ok(left)
    }

    fn parse_pattern_atom(&mut self) -> Result<Pattern> {
        match &self.peek().kind {
            TokenKind::Ident(s) if s == "_" => {
                let tok = self.bump();
                Ok(Pattern::Wildcard(tok.span))
            }
            TokenKind::Ident(s) => {
                let name = s.clone();
                let tok = self.bump();
                if self.peek().kind == TokenKind::ColonColon {
                    self.bump();
                    let (variant, vspan) = self.parse_ident()?;
                    if self.peek().kind == TokenKind::LParen {
                        self.bump();
                        let inner = self.parse_pattern()?;
                        let close = self.expect(TokenKind::RParen, "')'")?;
                        Ok(Pattern::EnumVariant {
                            enum_name: name,
                            variant,
                            payload: Some(Box::new(inner)),
                            span: tok.span.merge(close.span),
                        })
                    } else if self.peek().kind == TokenKind::LBrace {
                        let rec = self.parse_pattern_atom()?;
                        let end = rec.span();
                        Ok(Pattern::EnumVariant {
                            enum_name: name,
                            variant,
                            payload: Some(Box::new(rec)),
                            span: tok.span.merge(end),
                        })
                    } else {
                        Ok(Pattern::EnumVariant {
                            enum_name: name,
                            variant,
                            payload: None,
                            span: tok.span.merge(vspan),
                        })
                    }
                } else if self.peek().kind == TokenKind::LParen {
                    self.bump();
                    let inner = self.parse_pattern()?;
                    let close = self.expect(TokenKind::RParen, "')'")?;
                    Ok(Pattern::Newtype {
                        name,
                        inner: Box::new(inner),
                        span: tok.span.merge(close.span),
                    })
                } else if self.peek().kind == TokenKind::LBrace
                    && name.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                {
                    let rec = self.parse_pattern_atom()?;
                    if let Pattern::Record { fields, span: rspan } = rec {
                        Ok(Pattern::Struct {
                            name,
                            fields,
                            span: tok.span.merge(rspan),
                        })
                    } else {
                        unreachable!()
                    }
                } else {
                    Ok(Pattern::Ident(name, tok.span))
                }
            }
            TokenKind::Int(n) => {
                let n = *n;
                let tok = self.bump();
                Ok(Pattern::Literal(Literal::Int(n), tok.span))
            }
            TokenKind::Minus => {
                let m = self.bump();
                match self.peek().kind {
                    TokenKind::Int(n) => {
                        let t = self.bump();
                        Ok(Pattern::Literal(Literal::Int(-n), m.span.merge(t.span)))
                    }
                    TokenKind::Float(f) => {
                        let t = self.bump();
                        Ok(Pattern::Literal(Literal::Float(-f), m.span.merge(t.span)))
                    }
                    _ => Err(self.err_here("expected numeric literal after '-' in pattern")),
                }
            }
            TokenKind::Float(f) => {
                let f = *f;
                let tok = self.bump();
                Ok(Pattern::Literal(Literal::Float(f), tok.span))
            }
            TokenKind::Str(s) => {
                let s = s.clone();
                let tok = self.bump();
                Ok(Pattern::Literal(Literal::Str(s), tok.span))
            }
            TokenKind::Bool(b) => {
                let b = *b;
                let tok = self.bump();
                Ok(Pattern::Literal(Literal::Bool(b), tok.span))
            }
            TokenKind::Null => {
                let tok = self.bump();
                Ok(Pattern::Literal(Literal::Null, tok.span))
            }
            TokenKind::LBracket => {
                let open = self.bump();
                let mut elems = Vec::new();
                let mut rest = None;
                while self.peek().kind != TokenKind::RBracket && !self.is_eof() {
                    if self.peek().kind == TokenKind::DotDot {
                        self.bump();
                        let (name, _) = self.parse_ident()?;
                        rest = Some(name);
                        break;
                    }
                    elems.push(self.parse_pattern()?);
                    if self.peek().kind == TokenKind::Comma {
                        self.bump();
                    } else {
                        break;
                    }
                }
                let close = self.expect(TokenKind::RBracket, "']'")?;
                Ok(Pattern::List {
                    elems,
                    rest,
                    span: open.span.merge(close.span),
                })
            }
            TokenKind::LBrace => {
                let open = self.bump();
                let mut fields = Vec::new();
                while self.peek().kind != TokenKind::RBrace && !self.is_eof() {
                    let key = self.parse_key_segment()?;
                    let pat = if self.peek().kind == TokenKind::Colon
                        || self.peek().kind == TokenKind::Eq
                    {
                        self.bump();
                        self.parse_pattern()?
                    } else {
                        Pattern::Ident(key.clone(), self.peek().span)
                    };
                    fields.push((key, pat));
                    if self.peek().kind == TokenKind::Comma {
                        self.bump();
                    } else {
                        break;
                    }
                }
                let close = self.expect(TokenKind::RBrace, "'}'")?;
                Ok(Pattern::Record {
                    fields,
                    span: open.span.merge(close.span),
                })
            }
            _ => Err(self.err_here("expected pattern")),
        }
    }

    // Precedence climbing
    fn parse_pipe(&mut self) -> Result<Expr> {
        let mut expr = self.parse_coalesce()?;
        loop {
            let saved = self.pos;
            self.skip_newlines();
            if self.peek().kind == TokenKind::PipeGt {
                self.bump();
                self.skip_newlines();
                let right = self.parse_coalesce()?;
                let span = expr.span.merge(right.span);
                expr = Expr::new(
                    ExprKind::Binary {
                        op: BinaryOp::Pipe,
                        left: Box::new(expr),
                        right: Box::new(right),
                    },
                    span,
                );
            } else {
                self.pos = saved;
                break;
            }
        }
        Ok(expr)
    }

    fn parse_coalesce(&mut self) -> Result<Expr> {
        let mut expr = self.parse_or()?;
        while self.peek().kind == TokenKind::QuestionQ {
            self.bump();
            let right = self.parse_or()?;
            let span = expr.span.merge(right.span);
            expr = Expr::new(
                ExprKind::Binary {
                    op: BinaryOp::Coalesce,
                    left: Box::new(expr),
                    right: Box::new(right),
                },
                span,
            );
        }
        Ok(expr)
    }

    fn parse_or(&mut self) -> Result<Expr> {
        let mut expr = self.parse_and()?;
        while self.peek().kind == TokenKind::Or {
            self.bump();
            let right = self.parse_and()?;
            let span = expr.span.merge(right.span);
            expr = Expr::new(
                ExprKind::Binary {
                    op: BinaryOp::Or,
                    left: Box::new(expr),
                    right: Box::new(right),
                },
                span,
            );
        }
        Ok(expr)
    }

    fn parse_and(&mut self) -> Result<Expr> {
        let mut expr = self.parse_equality()?;
        while self.peek().kind == TokenKind::And {
            self.bump();
            let right = self.parse_equality()?;
            let span = expr.span.merge(right.span);
            expr = Expr::new(
                ExprKind::Binary {
                    op: BinaryOp::And,
                    left: Box::new(expr),
                    right: Box::new(right),
                },
                span,
            );
        }
        Ok(expr)
    }

    fn parse_equality(&mut self) -> Result<Expr> {
        let mut expr = self.parse_comparison()?;
        loop {
            let op = match self.peek().kind {
                TokenKind::EqEq => BinaryOp::Eq,
                TokenKind::NotEq => BinaryOp::NotEq,
                _ => break,
            };
            self.bump();
            let right = self.parse_comparison()?;
            let span = expr.span.merge(right.span);
            expr = Expr::new(
                ExprKind::Binary {
                    op,
                    left: Box::new(expr),
                    right: Box::new(right),
                },
                span,
            );
        }
        Ok(expr)
    }

    fn parse_comparison(&mut self) -> Result<Expr> {
        let mut expr = self.parse_merge_concat()?;
        loop {
            let op = match self.peek().kind {
                TokenKind::Lt => BinaryOp::Lt,
                TokenKind::LtEq => BinaryOp::LtEq,
                TokenKind::Gt => BinaryOp::Gt,
                TokenKind::GtEq => BinaryOp::GtEq,
                _ => break,
            };
            self.bump();
            let right = self.parse_merge_concat()?;
            let span = expr.span.merge(right.span);
            expr = Expr::new(
                ExprKind::Binary {
                    op,
                    left: Box::new(expr),
                    right: Box::new(right),
                },
                span,
            );
        }
        Ok(expr)
    }

    fn parse_merge_concat(&mut self) -> Result<Expr> {
        let mut expr = self.parse_additive()?;
        loop {
            let op = match self.peek().kind {
                TokenKind::PlusPlus => BinaryOp::Concat,
                TokenKind::SlashSlash => BinaryOp::Merge,
                _ => break,
            };
            self.bump();
            let right = self.parse_additive()?;
            let span = expr.span.merge(right.span);
            expr = Expr::new(
                ExprKind::Binary {
                    op,
                    left: Box::new(expr),
                    right: Box::new(right),
                },
                span,
            );
        }
        Ok(expr)
    }

    fn parse_additive(&mut self) -> Result<Expr> {
        let mut expr = self.parse_multiplicative()?;
        loop {
            let op = match self.peek().kind {
                TokenKind::Plus => BinaryOp::Add,
                TokenKind::Minus => BinaryOp::Sub,
                _ => break,
            };
            self.bump();
            let right = self.parse_multiplicative()?;
            let span = expr.span.merge(right.span);
            expr = Expr::new(
                ExprKind::Binary {
                    op,
                    left: Box::new(expr),
                    right: Box::new(right),
                },
                span,
            );
        }
        Ok(expr)
    }

    fn parse_multiplicative(&mut self) -> Result<Expr> {
        let mut expr = self.parse_unary()?;
        loop {
            let op = match self.peek().kind {
                TokenKind::Star => BinaryOp::Mul,
                TokenKind::Slash => BinaryOp::Div,
                TokenKind::Percent => BinaryOp::Mod,
                _ => break,
            };
            self.bump();
            let right = self.parse_unary()?;
            let span = expr.span.merge(right.span);
            expr = Expr::new(
                ExprKind::Binary {
                    op,
                    left: Box::new(expr),
                    right: Box::new(right),
                },
                span,
            );
        }
        Ok(expr)
    }

    fn parse_unary(&mut self) -> Result<Expr> {
        match self.peek().kind {
            TokenKind::Minus => {
                let op = self.bump();
                let inner = self.parse_unary()?;
                let span = op.span.merge(inner.span);
                Ok(Expr::new(
                    ExprKind::Unary {
                        op: UnaryOp::Neg,
                        expr: Box::new(inner),
                    },
                    span,
                ))
            }
            TokenKind::Not => {
                let op = self.bump();
                let inner = self.parse_unary()?;
                let span = op.span.merge(inner.span);
                Ok(Expr::new(
                    ExprKind::Unary {
                        op: UnaryOp::Not,
                        expr: Box::new(inner),
                    },
                    span,
                ))
            }
            _ => self.parse_postfix(),
        }
    }

    fn parse_postfix(&mut self) -> Result<Expr> {
        let mut expr = self.parse_primary()?;
        loop {
            match self.peek().kind {
                TokenKind::LParen => {
                    self.bump();
                    self.skip_newlines();
                    let mut args = Vec::new();
                    while self.peek().kind != TokenKind::RParen && !self.is_eof() {
                        args.push(self.parse_expr()?);
                        self.skip_newlines();
                        if self.peek().kind == TokenKind::Comma {
                            self.bump();
                            self.skip_newlines();
                        } else {
                            break;
                        }
                    }
                    let close = self.expect(TokenKind::RParen, "')'")?;
                    let span = expr.span.merge(close.span);
                    expr = Expr::new(
                        ExprKind::Call {
                            callee: Box::new(expr),
                            args,
                        },
                        span,
                    );
                }
                TokenKind::Dot => {
                    self.bump();
                    let field_span = self.peek().span;
                    let field = self.parse_key_segment()?;
                    let span = expr.span.merge(field_span);
                    expr = Expr::new(
                        ExprKind::Field {
                            target: Box::new(expr),
                            field,
                        },
                        span,
                    );
                }
                TokenKind::LBracket => {
                    self.bump();
                    self.skip_newlines();
                    let index = self.parse_expr()?;
                    self.skip_newlines();
                    let close = self.expect(TokenKind::RBracket, "']'")?;
                    let span = expr.span.merge(close.span);
                    expr = Expr::new(
                        ExprKind::Index {
                            target: Box::new(expr),
                            index: Box::new(index),
                        },
                        span,
                    );
                }
                _ => break,
            }
        }
        Ok(expr)
    }

    fn parse_primary(&mut self) -> Result<Expr> {
        match &self.peek().kind {
            TokenKind::Int(n) => {
                let n = *n;
                let tok = self.bump();
                Ok(Expr::new(ExprKind::Literal(Literal::Int(n)), tok.span))
            }
            TokenKind::Float(f) => {
                let f = *f;
                let tok = self.bump();
                Ok(Expr::new(ExprKind::Literal(Literal::Float(f)), tok.span))
            }
            TokenKind::Str(s) => {
                let s = s.clone();
                let tok = self.bump();
                parse_interpolated_string(&s, tok.span)
            }
            TokenKind::Bool(b) => {
                let b = *b;
                let tok = self.bump();
                Ok(Expr::new(ExprKind::Literal(Literal::Bool(b)), tok.span))
            }
            TokenKind::Null => {
                let tok = self.bump();
                Ok(Expr::new(ExprKind::Literal(Literal::Null), tok.span))
            }
            TokenKind::Ident(s) => {
                let name = s.clone();
                let tok = self.bump();
                if self.peek().kind == TokenKind::ColonColon {
                    self.bump();
                    let (variant, vspan) = self.parse_ident()?;
                    if self.peek().kind == TokenKind::LBrace {
                        let rec = self.parse_record()?;
                        let end = rec.span;
                        return Ok(Expr::new(
                            ExprKind::Call {
                                callee: Box::new(Expr::new(
                                    ExprKind::EnumPath {
                                        enum_name: name,
                                        variant,
                                    },
                                    tok.span.merge(vspan),
                                )),
                                args: vec![rec],
                            },
                            tok.span.merge(end),
                        ));
                    }
                    Ok(Expr::new(
                        ExprKind::EnumPath {
                            enum_name: name,
                            variant,
                        },
                        tok.span.merge(vspan),
                    ))
                } else if self.peek().kind == TokenKind::LBrace
                    && name.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                {
                    let rec = self.parse_record()?;
                    let end = rec.span;
                    if let ExprKind::Record(fields) = rec.kind {
                        Ok(Expr::new(
                            ExprKind::StructInit { name, fields },
                            tok.span.merge(end),
                        ))
                    } else {
                        unreachable!()
                    }
                } else {
                    Ok(Expr::new(ExprKind::Var(name), tok.span))
                }
            }
            TokenKind::LParen => {
                let open = self.bump();
                self.skip_newlines();
                let inner = self.parse_expr()?;
                self.skip_newlines();
                let close = self.expect(TokenKind::RParen, "')'")?;
                Ok(Expr::new(inner.kind, open.span.merge(close.span)))
            }
            TokenKind::LBracket => self.parse_list(),
            TokenKind::LBrace => self.parse_record(),
            _ => Err(self.err_here(&format!(
                "expected expression, found {:?}",
                self.peek().kind
            ))),
        }
    }

    fn parse_list(&mut self) -> Result<Expr> {
        let open = self.expect(TokenKind::LBracket, "'['")?;
        self.skip_newlines();
        let mut items = Vec::new();
        while self.peek().kind != TokenKind::RBracket && !self.is_eof() {
            items.push(self.parse_expr()?);
            self.skip_newlines();
            if self.peek().kind == TokenKind::Comma {
                self.bump();
                self.skip_newlines();
            } else {
                break;
            }
        }
        let close = self.expect(TokenKind::RBracket, "']'")?;
        Ok(Expr::new(ExprKind::List(items), open.span.merge(close.span)))
    }

    fn parse_record(&mut self) -> Result<Expr> {
        self.parse_brace_block_or_record()
    }

    /// Parses either a record literal `{ a = 1, b }` OR a scoped block `{ let x = 1; ... }`.
    /// Inside a scoped block with `let` bindings, the body can be either a final expression
    /// (`{ let sys = ...; { default = ... } }`) OR direct record fields (`{ let pkg = ...; usl = pkg, default = pkg }`).
    fn parse_brace_block_or_record(&mut self) -> Result<Expr> {
        let open = self.expect(TokenKind::LBrace, "'{'")?;
        self.skip_newlines();

        if self.peek().kind == TokenKind::Let {
            let mut bindings = Vec::new();
            while self.peek().kind == TokenKind::Let {
                self.bump();
                let (name, _) = self.parse_ident()?;
                let ty = if self.peek().kind == TokenKind::Colon {
                    self.bump();
                    Some(self.parse_type_expr()?)
                } else {
                    None
                };
                self.expect(TokenKind::Eq, "'='")?;
                self.skip_newlines();
                let value = self.parse_expr()?;
                bindings.push((name, ty, value));
                self.skip_newlines();
                if matches!(self.peek().kind, TokenKind::Comma | TokenKind::Semicolon) {
                    self.bump();
                    self.skip_newlines();
                }
            }

            let is_record_fields = self.looks_like_record_field();
            let body = if is_record_fields {
                let mut fields = Vec::new();
                while self.peek().kind != TokenKind::RBrace && !self.is_eof() {
                    let key_path = self.parse_key_path()?;
                    let val = if self.peek().kind == TokenKind::Eq
                        || self.peek().kind == TokenKind::Colon
                    {
                        self.bump();
                        self.skip_newlines();
                        self.parse_expr()?
                    } else if key_path.len() == 1 {
                        let span = self.peek_at(0).span;
                        Expr::new(ExprKind::Var(key_path[0].clone()), span)
                    } else {
                        return Err(self.err_here("expected '=' after dotted key in block"));
                    };
                    let (top_key, nested_val) = nest_record_key_path(key_path, val);
                    fields.push((top_key, nested_val));
                    self.skip_newlines();
                    if matches!(self.peek().kind, TokenKind::Comma | TokenKind::Semicolon) {
                        self.bump();
                        self.skip_newlines();
                    }
                }
                let close_span = self.peek().span;
                Expr::new(ExprKind::Record(fields), open.span.merge(close_span))
            } else {
                let expr = self.parse_expr()?;
                self.skip_newlines();
                expr
            };

            let close = self.expect(TokenKind::RBrace, "'}'")?;
            return Ok(Expr::new(
                ExprKind::LetIn {
                    bindings,
                    body: Box::new(body),
                },
                open.span.merge(close.span),
            ));
        }

        if self.peek().kind == TokenKind::RBrace {
            let close = self.bump();
            return Ok(Expr::new(
                ExprKind::Record(Vec::new()),
                open.span.merge(close.span),
            ));
        }

        if !self.looks_like_record_field() && !self.looks_like_shorthand_record() {
            let expr = self.parse_expr()?;
            self.skip_newlines();
            let close = self.expect(TokenKind::RBrace, "'}'")?;
            return Ok(Expr::new(expr.kind, open.span.merge(close.span)));
        }

        let mut fields = Vec::new();
        while self.peek().kind != TokenKind::RBrace && !self.is_eof() {
            let key_path = self.parse_key_path()?;
            let val = if self.peek().kind == TokenKind::Eq || self.peek().kind == TokenKind::Colon {
                self.bump();
                self.skip_newlines();
                self.parse_expr()?
            } else if key_path.len() == 1 {
                let span = self.peek_at(0).span;
                Expr::new(ExprKind::Var(key_path[0].clone()), span)
            } else {
                return Err(self.err_here("expected '=' after dotted key in record literal"));
            };
            let (top_key, nested_val) = nest_record_key_path(key_path, val);
            fields.push((top_key, nested_val));
            self.skip_newlines();
            if self.peek().kind == TokenKind::Comma {
                self.bump();
                self.skip_newlines();
            }
        }
        let close = self.expect(TokenKind::RBrace, "'}'")?;
        Ok(Expr::new(
            ExprKind::Record(fields),
            open.span.merge(close.span),
        ))
    }

    fn looks_like_shorthand_record(&self) -> bool {
        matches!(self.peek_at(0).kind, TokenKind::Ident(_))
            && matches!(self.peek_at(1).kind, TokenKind::Comma)
    }

    fn looks_like_record_field(&self) -> bool {
        let mut i = 0;
        loop {
            match self.peek_at(i).kind {
                TokenKind::Ident(_)
                | TokenKind::Str(_)
                | TokenKind::Type
                | TokenKind::In
                | TokenKind::As
                | TokenKind::From
                | TokenKind::Match
                | TokenKind::Import
                | TokenKind::Fn
                | TokenKind::Newtype
                | TokenKind::Struct
                | TokenKind::Enum => i += 1,
                _ => return false,
            }
            if self.peek_at(i).kind == TokenKind::Minus
                && matches!(self.peek_at(i + 1).kind, TokenKind::Ident(_))
            {
                i += 2;
                continue;
            }
            if self.peek_at(i).kind == TokenKind::Dot {
                i += 1;
                continue;
            }
            return matches!(self.peek_at(i).kind, TokenKind::Eq | TokenKind::Colon);
        }
    }
}
fn nest_record_key_path(mut path: Vec<String>, val: Expr) -> (String, Expr) {
    if path.len() == 1 {
        return (path.pop().unwrap(), val);
    }
    let first = path.remove(0);
    let span = val.span;
    let mut acc = val;
    for seg in path.into_iter().rev() {
        acc = Expr::new(ExprKind::Record(vec![(seg, acc)]), span);
    }
    (first, acc)
}

fn parse_interpolated_string(raw: &str, span: Span) -> Result<Expr> {
    if !raw.contains("${") {
        return Ok(Expr::new(ExprKind::Literal(Literal::Str(raw.to_string())), span));
    }
    let bytes = raw.as_bytes();
    let mut parts = Vec::new();
    let mut lit = String::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'$' && bytes.get(i + 1) == Some(&b'{') {
            if !lit.is_empty() {
                parts.push(StringPart::Literal(std::mem::take(&mut lit)));
            }
            i += 2;
            let expr_start = i;
            let mut depth = 1usize;
            let mut in_str = false;
            while i < bytes.len() && depth > 0 {
                match bytes[i] {
                    b'"' => in_str = !in_str,
                    b'\\' if in_str => {
                        i += 1;
                    }
                    b'{' if !in_str => depth += 1,
                    b'}' if !in_str => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            if depth != 0 {
                return Err(Diagnostic::new(
                    ErrorKind::Parse,
                    "unterminated `${...}` string interpolation",
                    Some(span),
                ));
            }
            let inner_src = &raw[expr_start..i];
            let inner_expr = Parser::parse_expr_str(inner_src)?;
            parts.push(StringPart::Expr(inner_expr));
            i += 1; // skip '}'
        } else {
            let ch = raw[i..].chars().next().unwrap();
            lit.push(ch);
            i += ch.len_utf8();
        }
    }
    if !lit.is_empty() {
        parts.push(StringPart::Literal(lit));
    }
    Ok(Expr::new(ExprKind::StringInterp(parts), span))
}
