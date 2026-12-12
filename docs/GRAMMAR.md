# Zyl grammar (reference)

The grammar the parser implements, frozen with the lossless tree in Phase 2.
`docs/DESIGN.md` §4 is the sketch this refines; where they differ, this file
and `crates/zyl-parser` agree, and the design is the one to fix.

## Lexical structure

- Source is UTF-8. Identifiers are ASCII `[A-Za-z_][A-Za-z0-9_]*`.
- Statements end with `;`, always. No automatic insertion.
- Comments: `//` line, nestable `/* ... */` block, `///` doc (a line comment
  that attaches to the next item).
- `'name` is a label. Zyl has no lifetimes, so a quote followed by an
  identifier and no closing quote is never a character literal.
- Attributes: `@name(arg, ...)`.
- Keywords: `arena as break const continue crate dyn else enum extern false
  fn for if impl import in let loop match mod mut pub return self Self static
  struct trait true type unchecked unsafe where while`.
- Primitive type keywords (never shadowable): `int float char bool str string
  i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64`. `int` is `i64`, `float` is
  `f64` (`int_and_i64_are_the_same_type_by_construction`). The formatter
  preserves the spelling the author wrote (`i64` stays `i64`) rather than
  rewriting it to `int`: the names are the same type, and normalisation
  would rewrite tokens without changing meaning. (Decided 2026-12-12;
  earlier drafts of this page promised normalisation.)
- Integer literals: decimal, `0x` hex, `0b` binary, `0o` octal, `_` between
  digits only. Float literals: `3.5`, `1_000.5_0`, `1e10`, `1E-3`.
- Character literals hold exactly one Unicode scalar: `'a'`, `'\n'`,
  `'\u{1F600}'`.
- Strings: `"..."` with escapes and `${expr}` interpolation sections;
  `r"..."` / `r#"..."#` raw strings; `b"..."` / `br"..."` byte strings.
  The parser decomposes an interpolated string into an
  `InterpolatedString` node: chunk tokens (`" ... ${`, `} ... "`) alternate
  with the parsed `${expr}` expressions, all partitioning the original
  token span so the tree stays lossless. Semantics restricts parts to
  int/float/bool/char/string/`str` (else `E2009`); MIR lowering desugars
  to concatenation with `to_string()`. An escaped `\${` is literal text.

## Grammar

```ebnf
Program       = { Item } ;
Item          = { Attribute } [ "pub" ] [ "unsafe" ] [ "extern" [ StrLit ] ]
                ( FnDecl | StructDecl | EnumDecl | TraitDecl | ImplBlock
                | TypeDecl | ModDecl | ImportDecl | ConstDecl ) ;
Attribute     = "@" Ident { "::" Ident } [ "(" [ Expr { "," Expr } ] ")" ] ;

FnDecl        = "fn" Ident Generics? "(" Params? ")" "->" Type
                { Contract } [ WhereClause ] Block ;
                (* in a trait: Block | ";"  ·  extern: Block | ";" *)
Params        = Param { "," Param } ","? ;
Param         = [ "&" ] [ "mut" ] "self" [ ":" Type ]
              | [ "mut" ] Ident ":" Type ;
Contract      = ("requires" | "ensures") Expr ;
Generics      = "<" GenericParam { "," GenericParam } ","? ">" ;
GenericParam  = Ident [ ":" Bound { "+" Bound } ] ;
Bound         = Path Generics? ;
WhereClause   = "where" Predicate { "," Predicate } ;
Predicate     = Type ":" Bound { "+" Bound } ;

StructDecl    = "struct" Ident Generics? [ WhereClause ] FieldListB ;
EnumDecl      = "enum" Ident Generics? [ WhereClause ]
                "{" Variant { "," Variant } ","? "}" ;
Variant       = Ident [ "(" FieldList ")" | FieldListB ] ;
FieldListB    = "{" [ Field { "," Field } ","? ] "}" ;
Field         = [ "pub" ] ( Ident ":" Type | Type ) [ "=" Expr ] ;
                (* bare Type only for positional enum fields *)

TraitDecl     = "trait" Ident Generics? [ ":" Bound { "+" Bound } ]
                [ WhereClause ] "{" TraitItem { TraitItem } "}" ;
TraitItem     = FnDecl | TypeDecl | ConstDecl ;
ImplBlock     = "impl" Generics? Type [ "for" Type ] [ WhereClause ]
                "{" { FnDecl | TypeDecl | ConstDecl } "}" ;

TypeDecl      = "type" Ident Generics? "=" Type [ "where" Expr ] ";" ;
                (* the trailing where is a refinement, e.g. 0..=100 *)
ModDecl       = "mod" Ident ( ";" | "{" { Item } "}" ) ;
ImportDecl    = "import" Path [ "::{" IdentList "}" ] ";" ;
ConstDecl     = "const" Ident [ ":" Type ] "=" Expr ";" ;

Type          = Primitive
              | "&" [ "mut" ] Type
              | "*" ("const" | "mut") Type
              | "[" Type ";" Expr "]"        (* fixed array *)
              | "[" Type "]"                  (* slice *)
              | "(" ")"                       (* unit *)
              | "(" Type "," Type { "," Type } ")"
              | "(" Type ")"                  (* parse error: arity at least 2 *)
              | "dyn" Path { "+" Bound }
              | Path [ "<" Type { "," Type } ">" ] ;
Path          = ("crate" | "self" | "Self" | Ident) { "::" Ident } ;

Block         = "{" { Stmt } [ Expr ] "}" ;
Stmt          = LetStmt | (Item) | ExprStmt | "invariant" Expr ";"? ;
LetStmt       = ("let" ["mut"] | "const") Pattern [ ":" Type ] "=" Expr ";" ;
ExprStmt      = Expr [ ";" ] ;

Expr          = Assignment ;
Assignment    = Range { AssignOp Assignment } ;      (* right-assoc *)
AssignOp      = "=" | "+=" | "-=" | "*=" | "/=" | "%="
              | "&=" | "|=" | "^=" | "<<=" | ">>=" ;
Range         = LogicOr [ (".." | "..=") LogicOr ] ;
LogicOr       = LogicAnd { "||" LogicAnd } ;
LogicAnd      = BitOr { "&&" BitOr } ;
BitOr         = BitXor { "|" BitXor } ;
BitXor        = BitAnd { "^" BitAnd } ;
BitAnd        = Equality { "&" Equality } ;
Equality      = Comparison { ("==" | "!=") Comparison } ;
Comparison    = Shift { ("<" | "<=" | ">" | ">=") Shift } ;
Shift         = Additive { ("<<" | ">>") Additive } ;
Additive      = Multiplicative { ("+" | "-") Multiplicative } ;
Multiplicative= Cast { ("*" | "/" | "%") Cast } ;
Cast          = Unary { "as" Type } ;

Unary         = ("-" | "!" | "*" | "~") Unary
              | "&" [ "mut" ] Unary
              | Postfix ;
Postfix       = Primary { "(" [ Expr { "," Expr } ] ")"
                        | "." Ident
                        | "[" Expr "]"
                        | "?" } ;
Primary       = Literal | "(" [ Expr { "," Expr } ] ")" | "[" ArrayElems "]"
              | Path [ StructLit ] | Block | IfExpr | MatchExpr
              | LoopExpr | WhileExpr | ForExpr | Closure
              | ReturnExpr | BreakExpr | ContinueExpr
              | "unsafe" Block | "arena" Ident Block | "unchecked" Block ;

StructLit     = "{" [ FieldInit { "," FieldInit } ","? ] "}" ;
FieldInit     = ".." Expr | Ident [ ":" Expr ] ;

IfExpr        = "if" [ "let" Pattern "=" ] Expr Block
                [ "else" ( IfExpr | Block ) ] ;
WhileExpr     = "while" [ "let" Pattern "=" ] Expr Block ;
LoopExpr      = [ Label ":" ] "loop" Block ;
ForExpr       = "for" Pattern "in" Expr Block ;
MatchExpr     = "match" Expr "{" { MatchArm } "}" ;
MatchArm      = Pattern [ "if" Expr ] "=>" Expr ","? ;
Closure       = "|" [ Param { "," Param } ] "|" ( Block | Expr ) ;
ReturnExpr    = "return" [ Expr ] ;
BreakExpr     = "break" [ Label ] [ Expr ] ;
ContinueExpr  = "continue" [ Label ] ;
Label         = "'" Ident ;

Pattern       = SinglePattern { "|" SinglePattern } ;
SinglePattern = "_" | LiteralPattern
              | LiteralPattern (".." | "..=") [ LiteralPattern ]
              | Binding [ "@" SinglePattern ]
              | Path [ "(" PatternList ")" | StructPattern ]
              | "(" [ PatternList ] ")" | "[" PatternList "]"
              | "&" [ "mut" ] SinglePattern ;
StructPattern = "{" [ FieldPat { "," FieldPat } ","? ] "}" ;
FieldPat      = ".." [ Pattern ] | Ident [ ":" Pattern ] ;
```

Notes the parser enforces:

- **No turbofish.** `<...>` is generic arguments only in type position; in
  expressions `<` is comparison. `Vec<Vec<int>>` works because the type
  parser splits a fused `>>` token when it needs the first `>`.
- **Struct literals are suppressed where a block follows**: if/while
  conditions, match scrutinees and guards, `for` iterables, and contracts
  parse with struct literals disabled, so `{` opens the block.
- **A block is an expression.** Its last expression, without `;`, is the
  value; a trailing `;` makes it `()`. An expression statement ending in
  `}` needs no `;`.
- **Labels prefix** `loop`, `while`, `for`, or a bare block.
- **`if let` / `while let`** are sugar recorded directly in the `If`/`While`
  node (the pattern and `=` are children before the scrutinee).
- **Error recovery**: a failed expectation reports one `E0001` and leaves the
  token; constructs synchronise to `;`, `}`, a closing delimiter, or an item
  keyword. The tree always contains every token exactly once, in order.
