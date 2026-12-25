"""Exact arithmetic and unit conversion, so the model never does sums in its head."""
from __future__ import annotations

import ast
import math
import operator
import re

_OPS = {
    ast.Add: operator.add, ast.Sub: operator.sub, ast.Mult: operator.mul, ast.Div: operator.truediv,
    ast.FloorDiv: operator.floordiv, ast.Mod: operator.mod, ast.USub: operator.neg, ast.UAdd: operator.pos,
}
_FUNCS = {
    "sqrt": math.sqrt, "sin": math.sin, "cos": math.cos, "tan": math.tan, "log": math.log, "log10": math.log10,
    "ln": math.log, "exp": math.exp, "abs": abs, "round": round, "min": min, "max": max,
    "radians": math.radians, "degrees": math.degrees, "floor": math.floor, "ceil": math.ceil,
}
_NAMES = {"pi": math.pi, "e": math.e}


def evaluate(expression: str) -> float:
    """Evaluate arithmetic only: numbers, operators and the functions above. Never eval()."""
    text = expression.replace("^", "**").replace("×", "*").replace("÷", "/").replace("−", "-")
    if not re.search(r"min|max|round|log", text, re.I):      # there a comma separates arguments
        text = re.sub(r"(?<=\d),(?=\d)", "", text)
    # "200 + 10%" means ten percent of the 200, as on any pocket calculator.
    text = re.sub(r"^(.+?)\s*([+-])\s*(\d+(?:\.\d+)?)\s*%\s*$", r"(\1)*(1\2\3/100)", text)
    text = re.sub(r"(\d+(?:\.\d+)?)\s*%\s*of\b", r"(\1/100)*", text, flags=re.I)
    text = re.sub(r"(\d+(?:\.\d+)?)\s*%(?!\s*[\w(.])", r"(\1/100)", text)

    def walk(node):
        if isinstance(node, ast.Constant) and type(node.value) in (int, float):
            return node.value
        if isinstance(node, ast.Name) and node.id.lower() in _NAMES:
            return _NAMES[node.id.lower()]
        if isinstance(node, ast.UnaryOp) and type(node.op) in _OPS:
            return _OPS[type(node.op)](walk(node.operand))
        if isinstance(node, ast.BinOp):
            left, right = walk(node.left), walk(node.right)
            if isinstance(node.op, ast.Pow):
                if left and abs(right) * abs(math.log10(abs(left))) > 300:
                    raise ValueError("that number is too large")
                return left ** right
            if type(node.op) in _OPS:
                return _OPS[type(node.op)](left, right)
        if isinstance(node, ast.Call) and isinstance(node.func, ast.Name) and not node.keywords:
            fn = _FUNCS.get(node.func.id.lower())
            if fn:
                return fn(*(walk(a) for a in node.args))
        raise ValueError("only numbers, + - * / ^ % and common functions work here")

    if len(text) > 300:
        raise ValueError("that expression is too long")
    result = walk(ast.parse(text.strip(), mode="eval").body)
    if isinstance(result, complex):
        raise ValueError("that has no real answer")
    return result


# unit -> (kind, size in the kind's base unit)
_UNITS = {
    "mm": ("length", .001), "cm": ("length", .01), "m": ("length", 1), "km": ("length", 1000),
    "in": ("length", .0254), "ft": ("length", .3048), "yd": ("length", .9144), "mi": ("length", 1609.344),
    "nmi": ("length", 1852),
    "mg": ("weight", 1e-6), "g": ("weight", .001), "kg": ("weight", 1), "tonne": ("weight", 1000),
    "oz": ("weight", .028349523125), "lb": ("weight", .45359237), "st": ("weight", 6.35029318),
    "ml": ("volume", .001), "l": ("volume", 1), "tsp": ("volume", .00492892159375),
    "tbsp": ("volume", .01478676478125), "cup": ("volume", .2365882365), "floz": ("volume", .0295735295625),
    "pint": ("volume", .473176473), "gal": ("volume", 3.785411784),
    "sqm": ("area", 1), "sqft": ("area", .09290304), "acre": ("area", 4046.8564224), "hectare": ("area", 10000),
    "cent": ("area", 40.468564224), "sqkm": ("area", 1e6), "sqmi": ("area", 2589988.110336),
    "m/s": ("speed", 1), "km/h": ("speed", 1 / 3.6), "mph": ("speed", .44704), "knot": ("speed", 1852 / 3600),
    "s": ("time", 1), "min": ("time", 60), "h": ("time", 3600), "day": ("time", 86400), "week": ("time", 604800),
    "b": ("data", 1), "kb": ("data", 1e3), "mb": ("data", 1e6), "gb": ("data", 1e9), "tb": ("data", 1e12),
    "j": ("energy", 1), "kj": ("energy", 1000), "cal": ("energy", 4.184), "kcal": ("energy", 4184),
    "wh": ("energy", 3600), "kwh": ("energy", 3.6e6),
}
_ALIASES = {
    "inch": "in", "inches": "in", "foot": "ft", "feet": "ft", "yard": "yd", "mile": "mi", "metre": "m", "meter": "m",
    "centimetre": "cm", "centimeter": "cm", "millimetre": "mm", "millimeter": "mm", "kilometre": "km",
    "kilometer": "km", "gram": "g", "kilogram": "kg", "kilo": "kg", "pound": "lb", "lbs": "lb", "ounce": "oz",
    "stone": "st", "litre": "l", "liter": "l", "millilitre": "ml", "milliliter": "ml", "gallon": "gal",
    "teaspoon": "tsp", "tablespoon": "tbsp", "fl oz": "floz", "kph": "km/h", "kmh": "km/h", "second": "s", "sec": "s",
    "minute": "min", "hour": "h", "hr": "h", "calorie": "kcal", "celsius": "c", "fahrenheit": "f", "kelvin": "k",
    "square foot": "sqft", "square feet": "sqft", "sq ft": "sqft", "square metre": "sqm", "square meter": "sqm",
    "sq m": "sqm", "m2": "sqm", "ft2": "sqft", "square km": "sqkm", "square mile": "sqmi",
}


def _unit(name: str) -> str:
    u = name.strip().lower().replace("°", "").strip()
    for candidate in (u, u.removesuffix("s")):
        found = _ALIASES.get(candidate, candidate)
        if found in _UNITS or found in ("c", "f", "k"):
            return found
    raise ValueError(f"I do not know the unit '{name}'")


def convert(value: float, src: str, dst: str) -> float:
    a, b = _unit(src), _unit(dst)
    if a in "cfk" and b in "cfk":
        kelvin = {"c": value + 273.15, "f": (value - 32) * 5 / 9 + 273.15, "k": value}[a]
        return {"c": kelvin - 273.15, "f": (kelvin - 273.15) * 9 / 5 + 32, "k": kelvin}[b]
    if a not in _UNITS or b not in _UNITS or _UNITS[a][0] != _UNITS[b][0]:
        raise ValueError(f"{src} and {dst} do not measure the same thing")
    return value * _UNITS[a][1] / _UNITS[b][1]


def show(n: float) -> str:
    if isinstance(n, int) or (abs(n) < 1e15 and n == int(n)):
        return f"{int(n):,}"
    return f"{n:,.6g}" if abs(n) < 1000 else f"{n:,.2f}"


def calculate(parameters: dict) -> str:
    p = parameters or {}
    expression = str(p.get("expression") or "").strip()
    if not expression:
        return "What should I work out?"
    try:
        value = evaluate(expression)
        if p.get("from_unit") and p.get("to_unit"):
            result = convert(value, str(p["from_unit"]), str(p["to_unit"]))
            return f"{show(value)} {p['from_unit']} = {show(result)} {p['to_unit']}"
        return f"{expression} = {show(value)}"
    except ZeroDivisionError:
        return "That divides by zero."
    except SyntaxError:
        return f"I could not read '{expression}' as a sum."
    except (ValueError, OverflowError, TypeError) as e:
        return f"I cannot work that out: {e}."


TOOL = {
    "name": "calculate",
    "description": (
        "Exact arithmetic, percentages and unit conversion (length, weight, volume, area, speed, time, "
        "temperature, data, energy). Always use it for sums beyond trivial ones instead of working them "
        "out yourself. For money between currencies use convert_currency."
    ),
    "parameters": {"type": "OBJECT", "properties": {
        "expression": {"type": "STRING", "description": "e.g. '18% of 2450', '(3+4)*sqrt(16)', or just the amount to convert."},
        "from_unit": {"type": "STRING", "description": "For a conversion, e.g. 'feet'."},
        "to_unit": {"type": "STRING", "description": "For a conversion, e.g. 'cm'."},
    }, "required": ["expression"]},
    "handler": calculate,
}
