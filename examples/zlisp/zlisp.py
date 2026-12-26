#!/usr/bin/env python3
# zlisp -- a small Lisp interpreter (Python counterpart of zlisp.zyl).

import sys

sys.stdout.reconfigure(newline="\n")
sys.stderr.reconfigure(newline="\n")


class Nil:
    pass


NIL = Nil()


class Symbol:
    def __init__(self, name):
        self.name = name


class Closure:
    def __init__(self, params, body, env):
        self.params = params
        self.body = body
        self.env = env


class Builtin:
    def __init__(self, name):
        self.name = name


def parse_error_result():
    raise ValueError("parse error")


def is_int_token(text):
    if not text:
        return False
    i = 0
    if text[0] == "-":
        if len(text) == 1:
            return False
        i = 1
    while i < len(text):
        if text[i] < "0" or text[i] > "9":
            return False
        i += 1
    return True


class Parser:
    def __init__(self, source):
        self.source = source
        self.pos = 0

    def skip_space(self):
        while self.pos < len(self.source):
            c = self.source[self.pos]
            if c in " \t\n\r":
                self.pos += 1
            elif c == ";":
                while self.pos < len(self.source) and self.source[self.pos] != "\n":
                    self.pos += 1
            else:
                break

    def parse_expr(self):
        self.skip_space()
        if self.pos >= len(self.source):
            parse_error_result()
        c = self.source[self.pos]
        if c == "(":
            self.pos += 1
            items = []
            while True:
                self.skip_space()
                if self.pos >= len(self.source):
                    parse_error_result()
                if self.source[self.pos] == ")":
                    self.pos += 1
                    break
                items.append(self.parse_expr())
            if not items:
                return NIL
            return items
        if c == ")":
            parse_error_result()
        if c == "'":
            self.pos += 1
            return [Symbol("quote"), self.parse_expr()]
        start = self.pos
        while self.pos < len(self.source):
            ch = self.source[self.pos]
            if ch in " \t\n\r()';":
                break
            self.pos += 1
        if self.pos == start:
            parse_error_result()
        atom = self.source[start : self.pos]
        if is_int_token(atom):
            value = int(atom)
            if value < -(2**63) or value > 2**63 - 1:
                parse_error_result()
            return value
        return Symbol(atom)

    def parse_all(self):
        forms = []
        self.skip_space()
        while self.pos < len(self.source):
            forms.append(self.parse_expr())
            self.skip_space()
        return forms


def display(value):
    if value is NIL:
        return "()"
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, int):
        return str(value)
    if isinstance(value, Symbol):
        return value.name
    if isinstance(value, list):
        return "(" + " ".join(display(item) for item in value) + ")"
    if isinstance(value, Closure):
        return "<lambda>"
    if isinstance(value, Builtin):
        return "<builtin:" + value.name + ">"
    raise AssertionError("unknown value")


def truthy(value):
    if isinstance(value, bool):
        return value
    if value is NIL:
        return False
    return True


def values_equal(a, b):
    if a is NIL:
        return b is NIL
    if isinstance(a, bool):
        return isinstance(b, bool) and a == b
    if isinstance(a, int):
        return isinstance(b, int) and not isinstance(b, bool) and a == b
    if isinstance(a, Symbol):
        return isinstance(b, Symbol) and a.name == b.name
    if isinstance(a, list):
        return (
            isinstance(b, list)
            and len(a) == len(b)
            and all(values_equal(x, y) for x, y in zip(a, b))
        )
    return False


def trunc_div(a, b):
    q = abs(a) // abs(b)
    return -q if (a < 0) != (b < 0) else q


def trunc_rem(a, b):
    return a - trunc_div(a, b) * b


def int_at(args, index):
    value = args[index]
    if isinstance(value, int) and not isinstance(value, bool):
        return value
    raise EvalError("type error")


def call_builtin(name, args):
    if name == "+":
        total = 0
        for i in range(len(args)):
            total += int_at(args, i)
        return total
    if name == "*":
        total = 1
        for i in range(len(args)):
            total *= int_at(args, i)
        return total
    if name == "-":
        if not args:
            raise EvalError("wrong number of arguments")
        first = int_at(args, 0)
        if len(args) == 1:
            return -first
        total = first
        for i in range(1, len(args)):
            total -= int_at(args, i)
        return total
    if name in ("/", "%"):
        if len(args) != 2:
            raise EvalError("wrong number of arguments")
        a = int_at(args, 0)
        b = int_at(args, 1)
        if b == 0:
            raise EvalError("division by zero")
        return trunc_div(a, b) if name == "/" else trunc_rem(a, b)
    if name == "=":
        if len(args) != 2:
            raise EvalError("wrong number of arguments")
        return values_equal(args[0], args[1])
    if name in ("<", ">", "<=", ">="):
        if len(args) != 2:
            raise EvalError("wrong number of arguments")
        a = int_at(args, 0)
        b = int_at(args, 1)
        if name == "<":
            return a < b
        if name == ">":
            return a > b
        if name == "<=":
            return a <= b
        return a >= b
    if name == "list":
        return list(args) if args else NIL
    if name == "cons":
        if len(args) != 2:
            raise EvalError("wrong number of arguments")
        if args[1] is NIL:
            return [args[0]]
        if isinstance(args[1], list):
            return [args[0]] + args[1]
        raise EvalError("cons expects a list")
    if name == "car":
        if len(args) != 1:
            raise EvalError("wrong number of arguments")
        if isinstance(args[0], list):
            if not args[0]:
                raise EvalError("car of empty list")
            return args[0][0]
        if args[0] is NIL:
            raise EvalError("car of empty list")
        raise EvalError("type error")
    if name == "cdr":
        if len(args) != 1:
            raise EvalError("wrong number of arguments")
        if isinstance(args[0], list):
            rest = args[0][1:]
            return rest if rest else NIL
        if args[0] is NIL:
            raise EvalError("cdr of empty list")
        raise EvalError("type error")
    if name == "null?":
        if len(args) != 1:
            raise EvalError("wrong number of arguments")
        return args[0] is NIL
    if name == "list?":
        if len(args) != 1:
            raise EvalError("wrong number of arguments")
        return args[0] is NIL or isinstance(args[0], list)
    raise EvalError("not a function")


class EvalError(Exception):
    pass


class Frame:
    def __init__(self, parent):
        self.parent = parent
        self.names = []
        self.vals = []


class Interp:
    def __init__(self):
        self.frames = [Frame(-1)]
        for name in (
            "+",
            "-",
            "*",
            "/",
            "%",
            "=",
            "<",
            ">",
            "<=",
            ">=",
            "list",
            "cons",
            "car",
            "cdr",
            "null?",
            "list?",
        ):
            self.define(0, name, Builtin(name))

    def define(self, env, name, value):
        frame = self.frames[env]
        for i, existing in enumerate(frame.names):
            if existing == name:
                frame.vals[i] = value
                return
        frame.names.append(name)
        frame.vals.append(value)

    def lookup(self, env, name):
        current = env
        while current >= 0:
            frame = self.frames[current]
            for i, existing in enumerate(frame.names):
                if existing == name:
                    return frame.vals[i]
            current = frame.parent
        return None

    def new_frame(self, parent):
        self.frames.append(Frame(parent))
        return len(self.frames) - 1

    def eval(self, expr, env):
        if expr is NIL:
            return NIL
        if isinstance(expr, (bool, int, Symbol, Closure, Builtin)):
            if isinstance(expr, Symbol):
                value = self.lookup(env, expr.name)
                if value is None:
                    raise EvalError("unbound symbol: " + expr.name)
                return value
            return expr
        if isinstance(expr, list):
            return self.eval_list(expr, env)
        raise AssertionError("unknown expression")

    def eval_list(self, items, env):
        if not items:
            return NIL
        head = items[0]
        if isinstance(head, Symbol):
            name = head.name
            if name == "quote":
                if len(items) != 2:
                    raise EvalError("wrong number of arguments")
                return items[1]
            if name == "if":
                return self.eval_if(items, env)
            if name == "define":
                return self.eval_define(items, env)
            if name == "lambda":
                return self.eval_lambda(items, env)
            if name == "let":
                return self.eval_let(items, env)
            if name == "begin":
                result = NIL
                for item in items[1:]:
                    result = self.eval(item, env)
                return result
        func = self.eval(items[0], env)
        args = [self.eval(item, env) for item in items[1:]]
        return self.apply(func, args)

    def eval_if(self, items, env):
        if len(items) not in (3, 4):
            raise EvalError("wrong number of arguments")
        cond = self.eval(items[1], env)
        if truthy(cond):
            return self.eval(items[2], env)
        if len(items) == 4:
            return self.eval(items[3], env)
        return NIL

    @staticmethod
    def parse_params(sig):
        params = []
        for item in sig:
            if not isinstance(item, Symbol):
                raise EvalError("type error")
            params.append(item.name)
        return params

    def eval_define(self, items, env):
        if len(items) < 3:
            raise EvalError("wrong number of arguments")
        target = items[1]
        if isinstance(target, Symbol):
            if len(items) != 3:
                raise EvalError("wrong number of arguments")
            value = self.eval(items[2], env)
            self.define(env, target.name, value)
            return NIL
        if isinstance(target, list):
            if not target:
                raise EvalError("parse error")
            if not isinstance(target[0], Symbol):
                raise EvalError("type error")
            params = self.parse_params(target[1:])
            body = list(items[2:])
            self.define(env, target[0].name, Closure(params, body, env))
            return NIL
        raise EvalError("type error")

    def eval_lambda(self, items, env):
        if len(items) < 3:
            raise EvalError("wrong number of arguments")
        if not isinstance(items[1], list):
            raise EvalError("type error")
        params = self.parse_params(items[1])
        body = list(items[2:])
        return Closure(params, body, env)

    def eval_let(self, items, env):
        if len(items) < 3:
            raise EvalError("wrong number of arguments")
        if not isinstance(items[1], list):
            raise EvalError("type error")
        bindings = items[1]
        names = []
        vals = []
        for binding in bindings:
            if not isinstance(binding, list):
                raise EvalError("type error")
            if len(binding) != 2:
                raise EvalError("parse error")
            if not isinstance(binding[0], Symbol):
                raise EvalError("type error")
            names.append(binding[0].name)
            vals.append(self.eval(binding[1], env))
        child = self.new_frame(env)
        for name, value in zip(names, vals):
            self.define(child, name, value)
        result = NIL
        for item in items[2:]:
            result = self.eval(item, child)
        return result

    def apply(self, func, args):
        if isinstance(func, Builtin):
            return call_builtin(func.name, args)
        if isinstance(func, Closure):
            if len(args) != len(func.params):
                raise EvalError("wrong number of arguments")
            call_env = self.new_frame(func.env)
            for name, value in zip(func.params, args):
                self.define(call_env, name, value)
            result = NIL
            for item in func.body:
                result = self.eval(item, call_env)
            return result
        raise EvalError("not a function")


def is_define_form(expr):
    return (
        isinstance(expr, list)
        and len(expr) > 0
        and isinstance(expr[0], Symbol)
        and expr[0].name == "define"
    )


def main():
    args = sys.argv
    if len(args) != 2:
        sys.stderr.write("usage: zlisp <program>\n")
        sys.exit(2)
    try:
        with open(args[1], "r", encoding="utf-8", newline="") as handle:
            source = handle.read()
    except OSError:
        sys.stderr.write("error: cannot read file\n")
        sys.exit(2)
    try:
        forms = Parser(source).parse_all()
    except ValueError:
        sys.stderr.write("error: parse error\n")
        sys.exit(1)
    interp = Interp()
    for form in forms:
        try:
            value = interp.eval(form, 0)
        except EvalError as error:
            sys.stderr.write("error: " + str(error) + "\n")
            sys.exit(1)
        if not is_define_form(form):
            sys.stdout.write(display(value) + "\n")


if __name__ == "__main__":
    main()
