# Zyl

Zyl is a statically typed, native, general-purpose programming language for humans and machines that write code together.

Its thesis: the only trust mechanism that scales to machine-written code is machine-checked guarantee. Zyl spends its complexity budget on verification depth rather than syntax sugar.

- **Strict types** — no implicit conversion, no null, no exceptions, no overloading, exhaustive matching.
- **Three memory tiers** — owned/borrowed, arena, `unsafe`. Rust-style ownership, no lifetime annotations in source.
- **Diagnostics as a product** — stable codes, a span, a cause, and the smallest edit that fixes it.
- **No AI in the compiler** — AI-friendliness comes from removing ambiguity.

```zyl
enum Shape {
    Circle(radius: float),
    Rect { w: float, h: float },
    Empty,
}

fn area(s: Shape) -> float {
    match s {
        Shape::Circle(r) => 3.14159 * r * r,
        Shape::Rect { w, h } => w * h,
        Shape::Empty => 0.0,
    }
}

fn main() -> () {
    print(area(Shape::Circle(1.0)));
}
```

## Status

Design phase. The language is specified in [docs/DESIGN.md](docs/DESIGN.md); there is no compiler yet.

## Documents

| Document | Contents |
|---|---|
| [docs/DESIGN.md](docs/DESIGN.md) | Charter, strictness rules, grammar sketch, memory model, milestones |

## License

MIT — see [LICENSE](LICENSE).
