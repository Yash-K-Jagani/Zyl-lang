use std::path::{Path, PathBuf};

use zyl_common::FileId;
use zyl_lexer::{Keyword, PrimitiveType, Token, TokenKind, lex};

fn file() -> FileId {
    FileId(0)
}

fn lex_ok(source: &str) -> Vec<Token> {
    let (tokens, diagnostics) = lex(source, file());
    assert!(
        diagnostics.is_empty(),
        "unexpected diagnostics for {source:?}: {diagnostics:?}"
    );
    tokens
}

fn significant(source: &str) -> Vec<TokenKind> {
    lex_ok(source)
        .into_iter()
        .filter(|token| !token.kind.is_trivia() && token.kind != TokenKind::Eof)
        .map(|token| token.kind)
        .collect()
}

fn codes(source: &str) -> Vec<&'static str> {
    lex(source, file())
        .1
        .iter()
        .map(|diagnostic| diagnostic.code.0)
        .collect()
}

fn concatenated(tokens: &[Token], source: &str) -> String {
    let mut text = String::new();
    for token in tokens {
        text.push_str(token.text(source));
    }
    text
}

fn assert_spans_are_sound(source: &str) {
    let (tokens, _) = lex(source, file());
    assert_eq!(concatenated(&tokens, source), source);
    let mut previous_end = 0;
    for token in &tokens {
        assert!(
            token.span.start <= token.span.end,
            "reversed span {token:?} in {source:?}"
        );
        assert!(
            token.span.end as usize <= source.len(),
            "span past the end {token:?} in {source:?}"
        );
        assert!(
            token.span.start >= previous_end,
            "overlapping or unordered span {token:?} in {source:?}"
        );
        previous_end = token.span.end;
    }
    let eof = tokens.last().expect("always has EOF");
    assert_eq!(eof.kind, TokenKind::Eof);
    assert_eq!(eof.span.start as usize, source.len());
}

#[test]
fn lexes_a_let_binding_exactly() {
    let source = "let x: int = 1;";
    let tokens = lex_ok(source);
    let expected = [
        TokenKind::Keyword(Keyword::Let),
        TokenKind::Whitespace,
        TokenKind::Ident,
        TokenKind::Colon,
        TokenKind::Whitespace,
        TokenKind::Primitive(PrimitiveType::Int),
        TokenKind::Whitespace,
        TokenKind::Eq,
        TokenKind::Whitespace,
        TokenKind::Int,
        TokenKind::Semi,
        TokenKind::Eof,
    ];
    let actual: Vec<_> = tokens.iter().map(|token| token.kind).collect();
    assert_eq!(actual, expected);
    assert_eq!(concatenated(&tokens, source), source);

    assert_eq!((tokens[0].span.start, tokens[0].span.end), (0, 3));
    assert_eq!(tokens[2].text(source), "x");
    assert_eq!(tokens[9].text(source), "1");
    assert_eq!(tokens[10].text(source), ";");
}

#[test]
fn every_keyword_is_reserved() {
    let keywords = [
        ("arena", Keyword::Arena),
        ("as", Keyword::As),
        ("break", Keyword::Break),
        ("const", Keyword::Const),
        ("continue", Keyword::Continue),
        ("crate", Keyword::Crate),
        ("dyn", Keyword::Dyn),
        ("else", Keyword::Else),
        ("enum", Keyword::Enum),
        ("extern", Keyword::Extern),
        ("false", Keyword::False),
        ("fn", Keyword::Fn),
        ("for", Keyword::For),
        ("if", Keyword::If),
        ("impl", Keyword::Impl),
        ("import", Keyword::Import),
        ("in", Keyword::In),
        ("let", Keyword::Let),
        ("loop", Keyword::Loop),
        ("match", Keyword::Match),
        ("mod", Keyword::Mod),
        ("mut", Keyword::Mut),
        ("pub", Keyword::Pub),
        ("return", Keyword::Return),
        ("self", Keyword::SelfValue),
        ("Self", Keyword::SelfType),
        ("static", Keyword::Static),
        ("struct", Keyword::Struct),
        ("trait", Keyword::Trait),
        ("true", Keyword::True),
        ("type", Keyword::Type),
        ("unchecked", Keyword::Unchecked),
        ("unsafe", Keyword::Unsafe),
        ("where", Keyword::Where),
        ("while", Keyword::While),
    ];
    for (text, keyword) in keywords {
        assert_eq!(Keyword::from_ident(text), Some(keyword), "{text}");
        assert_eq!(significant(text), [TokenKind::Keyword(keyword)], "{text}");
    }
}

#[test]
fn every_primitive_is_a_keyword() {
    let primitives = [
        ("int", PrimitiveType::Int),
        ("float", PrimitiveType::Float),
        ("char", PrimitiveType::Char),
        ("bool", PrimitiveType::Bool),
        ("str", PrimitiveType::Str),
        ("string", PrimitiveType::String),
        ("i8", PrimitiveType::I8),
        ("i16", PrimitiveType::I16),
        ("i32", PrimitiveType::I32),
        ("i64", PrimitiveType::I64),
        ("i128", PrimitiveType::I128),
        ("u8", PrimitiveType::U8),
        ("u16", PrimitiveType::U16),
        ("u32", PrimitiveType::U32),
        ("u64", PrimitiveType::U64),
        ("u128", PrimitiveType::U128),
        ("f32", PrimitiveType::F32),
        ("f64", PrimitiveType::F64),
    ];
    for (text, primitive) in primitives {
        assert_eq!(PrimitiveType::from_ident(text), Some(primitive), "{text}");
        assert_eq!(
            significant(text),
            [TokenKind::Primitive(primitive)],
            "{text}"
        );
    }
}

#[test]
fn identifiers_are_ascii_and_not_keywords() {
    assert_eq!(
        significant("_ _x x_ x1 SelfValue self_"),
        [TokenKind::Ident; 6]
    );
}

#[test]
fn punctuation_uses_longest_match() {
    let source = ": :: . .. ..= -> => = == ! != < <= << <<= > >= >> >>= \
                  + += - -= * *= / /= % %= & && &= | || |= ^ ^= ? @ # $ \\";
    let expected = [
        TokenKind::Colon,
        TokenKind::ColonColon,
        TokenKind::Dot,
        TokenKind::DotDot,
        TokenKind::DotDotEq,
        TokenKind::Arrow,
        TokenKind::FatArrow,
        TokenKind::Eq,
        TokenKind::EqEq,
        TokenKind::Bang,
        TokenKind::BangEq,
        TokenKind::Lt,
        TokenKind::LtEq,
        TokenKind::Shl,
        TokenKind::ShlEq,
        TokenKind::Gt,
        TokenKind::GtEq,
        TokenKind::Shr,
        TokenKind::ShrEq,
        TokenKind::Plus,
        TokenKind::PlusEq,
        TokenKind::Minus,
        TokenKind::MinusEq,
        TokenKind::Star,
        TokenKind::StarEq,
        TokenKind::Slash,
        TokenKind::SlashEq,
        TokenKind::Percent,
        TokenKind::PercentEq,
        TokenKind::Amp,
        TokenKind::AmpAmp,
        TokenKind::AmpEq,
        TokenKind::Pipe,
        TokenKind::PipePipe,
        TokenKind::PipeEq,
        TokenKind::Caret,
        TokenKind::CaretEq,
        TokenKind::Question,
        TokenKind::At,
        TokenKind::Hash,
        TokenKind::Dollar,
        TokenKind::Backslash,
    ];
    assert_eq!(significant(source), expected);
}

#[test]
fn numbers_cover_every_base_and_shape() {
    assert_eq!(
        significant("0 42 1_000_000 0xFF 0b1010 0o777"),
        [TokenKind::Int; 6]
    );
    assert_eq!(
        significant("3.5 1_000.5_0 1e10 1E-3 2.0e+8"),
        [TokenKind::Float; 5]
    );
    assert_eq!(
        significant("1..2"),
        [TokenKind::Int, TokenKind::DotDot, TokenKind::Int]
    );
    assert_eq!(
        significant("1.foo"),
        [TokenKind::Int, TokenKind::Dot, TokenKind::Ident]
    );
    assert!(
        codes("0x 0b 0o 1_ 1__0 1_000_ 0x_FF")
            .iter()
            .all(|&c| c == "E0006")
    );
    assert!(codes("0b102 0o8 0xFG").iter().all(|&c| c == "E0010"));
    assert!(codes("0xFF").is_empty());
}

#[test]
fn strings_cover_escapes_and_interpolation() {
    assert_eq!(significant(r#""abc""#), [TokenKind::Str]);
    assert_eq!(significant(r#""a\n\t\\\"""#), [TokenKind::Str]);
    assert_eq!(significant(r#""sum = ${a + b}""#), [TokenKind::Str]);
    assert_eq!(significant(r#""${ { let x = 1; x } }""#), [TokenKind::Str]);
    assert_eq!(significant(r#""${ "inner ${x}" }""#), [TokenKind::Str]);
    assert_eq!(significant(r#""${ '\u{7D}' }""#), [TokenKind::Str]);
    assert_eq!(significant(r#"r"raw, no escapes\n""#), [TokenKind::RawStr]);
    assert_eq!(significant(r###"r#"a "quoted" b"#"###), [TokenKind::RawStr]);
    assert_eq!(significant(r#"b"bytes""#), [TokenKind::ByteStr]);
    assert_eq!(significant(r#"br"raw bytes\n""#), [TokenKind::ByteStr]);

    assert_eq!(codes(r#""unterminated"#), ["E0003"]);
    assert_eq!(codes("\"line\nbreak"), ["E0003"]);
    assert_eq!(codes(r#""${a"#), ["E0011"]);
    assert_eq!(codes(r#"r"unterminated"#), ["E0013"]);
    assert_eq!(codes(r#""bad \q escape""#), ["E0007"]);
    assert_eq!(codes(r#""bad \u{110000} escape""#), ["E0008"]);
    assert_eq!(codes(r#""bad \u{ZZ} escape""#), ["E0008"]);
}

#[test]
fn characters_hold_one_scalar() {
    assert_eq!(
        significant("'a' 'λ' '\\n' '\\u{1F600}'"),
        [TokenKind::Char; 4]
    );
    assert_eq!(codes("''"), ["E0012"]);
    assert_eq!(codes("'ab'"), ["E0012"]);
    assert_eq!(codes("'"), ["E0004"]);
    assert_eq!(codes("'\\q'"), ["E0007"]);
    // The arity span must end on a char boundary even after a multibyte
    // character (a mid-character span once crashed the renderer).
    let source = "'λx'";
    let (_, diagnostics) = lex(source, file());
    assert_eq!(diagnostics.len(), 1);
    assert!(source.is_char_boundary(diagnostics[0].primary.span.end as usize));
    assert_eq!(significant("'outer 'a"), [TokenKind::Label; 2]);
    assert_eq!(significant("'a'"), [TokenKind::Char]);
}

#[test]
fn comments_are_trivia_and_nest() {
    assert_eq!(significant("// hi"), []);
    assert_eq!(significant("/// doc"), []);
    assert_eq!(significant("/* a /* b */ c */"), []);
    assert_eq!(
        significant("let x = 1; // done"),
        [
            TokenKind::Keyword(Keyword::Let),
            TokenKind::Ident,
            TokenKind::Eq,
            TokenKind::Int,
            TokenKind::Semi,
        ]
    );

    let (tokens, diagnostics) = lex("/// doc\nfn", file());
    assert!(diagnostics.is_empty());
    assert_eq!(tokens[0].kind, TokenKind::DocComment);

    let (tokens, diagnostics) = lex("//// not a doc comment", file());
    assert!(diagnostics.is_empty());
    assert_eq!(tokens[0].kind, TokenKind::LineComment);

    assert_eq!(codes("/* never closed"), ["E0005"]);
    assert_eq!(codes("/* a /* b */"), ["E0005"]);
}

#[test]
fn unicode_is_reported_without_losing_bytes() {
    let (tokens, diagnostics) = lex("café", file());
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0].code.0, "E0009");
    assert_eq!(
        tokens
            .iter()
            .filter(|token| !token.kind.is_trivia())
            .map(|token| token.kind)
            .collect::<Vec<_>>(),
        [TokenKind::Ident, TokenKind::Eof]
    );
    assert_eq!(concatenated(&tokens, "café"), "café");

    assert_eq!(codes("🙂"), ["E0002"]);
    assert_eq!(codes("\u{200B}"), ["E0002"]);

    let (tokens, diagnostics) = lex("\u{FEFF}let", file());
    assert!(diagnostics.is_empty());
    assert_eq!(tokens[0].kind, TokenKind::Whitespace);
    assert_eq!(tokens[1].kind, TokenKind::Keyword(Keyword::Let));
}

#[test]
fn invalid_characters_stay_in_the_stream() {
    let source = "a \u{1F642} b";
    let (tokens, diagnostics) = lex(source, file());
    assert_eq!(diagnostics.len(), 1);
    assert!(tokens.iter().any(|token| token.kind == TokenKind::Unknown));
    assert_eq!(concatenated(&tokens, source), source);
}

fn corpus_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../zyl-driver/tests/corpus/diagnostics")
}

fn corpus_inputs() -> Vec<(String, String)> {
    let mut inputs = Vec::new();
    for entry in std::fs::read_dir(corpus_dir()).expect("corpus directory") {
        let dir = entry.expect("entry").path();
        let Ok(text) = std::fs::read_to_string(dir.join("input.zyl")) else {
            continue;
        };
        inputs.push((
            dir.file_name().unwrap().to_string_lossy().into_owned(),
            text,
        ));
    }
    inputs.sort();
    inputs
}

#[test]
fn every_corpus_file_round_trips_through_the_token_stream() {
    let inputs = corpus_inputs();
    assert_eq!(inputs.len(), 100);
    for (name, source) in inputs {
        let (tokens, _) = lex(&source, file());
        assert_eq!(
            concatenated(&tokens, &source),
            source,
            "case {name} is not lossless"
        );
        assert_spans_are_sound(&source);
    }
}

#[test]
fn every_prefix_of_every_corpus_file_is_lexed() {
    for (name, source) in corpus_inputs() {
        for (offset, _) in source.char_indices() {
            let _ = lex(&source[..offset], file());
        }
        let _ = lex(&source, file());
        assert!(!name.is_empty());
    }
}

fn xorshift(state: &mut u64) -> u64 {
    let mut value = *state;
    value ^= value << 13;
    value ^= value >> 7;
    value ^= value << 17;
    *state = value;
    value
}

#[test]
fn random_ascii_never_panics_and_spans_are_sound() {
    let mut state = 0x1234_5678_9abc_def0;
    for _ in 0..1500 {
        let length = (xorshift(&mut state) % 64) as usize;
        let mut source = String::with_capacity(length);
        for _ in 0..length {
            let byte = (xorshift(&mut state) % 128) as u8;
            source.push(byte as char);
        }
        assert_spans_are_sound(&source);
    }
}

#[test]
fn random_unicode_never_panics_and_spans_are_sound() {
    let alphabet = [
        'a', 'Z', '0', '_', ' ', '\t', '\n', '\r', '"', '\'', '\\', '$', '{', '}', '(', ')', '[',
        ']', ';', ':', '.', ',', '+', '-', '*', '/', '<', '>', '=', '&', '|', '!', '#', '@', 'é',
        '中', '🙂', '\u{FEFF}', '\0',
    ];
    let mut state = 0x0f0f_0f0f_dead_beef;
    for _ in 0..1500 {
        let length = (xorshift(&mut state) % 48) as usize;
        let mut source = String::new();
        for _ in 0..length {
            let index = (xorshift(&mut state) as usize) % alphabet.len();
            source.push(alphabet[index]);
        }
        assert_spans_are_sound(&source);
    }
}
