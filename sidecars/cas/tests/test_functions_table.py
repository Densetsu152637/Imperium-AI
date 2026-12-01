"""The function table equals the list below (by guard class), and nothing else can be called."""

import ast
from pathlib import Path

import pytest

from imperium_cas.functions import CONSTANTS, FUNCTIONS, GUARD_CLASSES
from imperium_cas.parse import ParseError, parse

# The list the input language may name, by guard class. Changing a name here is a deliberate
# decision: the table in `imperium_cas.functions` must change with it.
EXPECTED_TABLE: dict[str, set[str]] = {
    "symbolic": {
        "Abs",
        "acos",
        "acosh",
        "acot",
        "arg",
        "asin",
        "asinh",
        "atan",
        "atan2",
        "atanh",
        "conjugate",
        "cos",
        "cosh",
        "cot",
        "coth",
        "csc",
        "erf",
        "exp",
        "im",
        "ln",
        "log",
        "re",
        "sec",
        "sign",
        "sin",
        "sinh",
        "tan",
        "tanh",
    },
    "root": {"cbrt", "root", "sqrt"},
    "select": {"Max", "Min", "Mod", "ceiling", "floor", "gcd", "lcm"},
    "digits": {"binomial", "factorial", "fibonacci", "gamma", "lucas"},
    "capped": {"bernoulli", "catalan", "harmonic", "isprime", "nextprime", "prevprime", "prime"},
}


def test_the_expected_table_has_its_shape():
    assert set(EXPECTED_TABLE) == set(GUARD_CLASSES)
    assert sum(len(names) for names in EXPECTED_TABLE.values()) == 50


def test_the_table_equals_the_expected_list():
    ours: dict[str, set[str]] = {}
    for function in FUNCTIONS.values():
        ours.setdefault(function.guard_class, set()).add(function.name)
    assert ours == EXPECTED_TABLE


def test_every_name_has_one_entry_and_a_known_class():
    assert len(FUNCTIONS) == 50
    for name, function in FUNCTIONS.items():
        assert function.name == name
        assert function.guard_class in GUARD_CLASSES
        assert function.min_args >= 1
        assert function.max_args is None or function.max_args >= function.min_args


def test_the_table_is_frozen():
    with pytest.raises(TypeError):
        FUNCTIONS["eval"] = FUNCTIONS["sin"]  # type: ignore[index]
    with pytest.raises(TypeError):
        del FUNCTIONS["sin"]  # type: ignore[attr-defined]
    with pytest.raises(AttributeError):
        FUNCTIONS["sin"].name = "cos"  # type: ignore[misc]


def test_capped_functions_carry_their_caps():
    caps = {
        name: (function.cap_kind, function.cap)
        for name, function in FUNCTIONS.items()
        if function.guard_class == "capped"
    }
    assert caps == {
        "prime": ("value", 10**6),
        "nextprime": ("digits", 200),
        "prevprime": ("digits", 200),
        "isprime": ("digits", 200),
        "harmonic": ("value", 10_000),
        "bernoulli": ("value", 2_000),
        "catalan": ("value", 10_000),
    }
    for function in FUNCTIONS.values():
        if function.guard_class != "capped":
            assert function.cap is None


def test_constants():
    assert CONSTANTS == {"pi", "E", "I", "oo"}
    assert not CONSTANTS & set(FUNCTIONS)


@pytest.mark.parametrize(
    "name",
    [
        "eval",
        "exec",
        "compile",
        "getattr",
        "open",
        "sympify",
        "parse_expr",
        "lambdify",
        "S",
        "Symbol",
        "Integral",
        "Eq",
        "expand",
        "solve",
        "simplify",
        "factor",
        "diff",
        "N",
    ],
)
def test_a_name_outside_the_table_cannot_be_called(name):
    assert name not in FUNCTIONS
    with pytest.raises(ParseError, match="unknown function"):
        parse(f"{name}(1)")


def test_the_table_module_does_not_import_sympy():
    """The table holds names and guard classes as data; the SymPy callables come in `build.py`."""
    import imperium_cas.functions as functions

    tree = ast.parse(Path(functions.__file__).read_text(encoding="utf-8"))
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            assert all(not alias.name.startswith("sympy") for alias in node.names)
        if isinstance(node, ast.ImportFrom):
            assert not (node.module or "").startswith("sympy")
