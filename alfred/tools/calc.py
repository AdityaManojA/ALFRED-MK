"""Offline helpers: sums and units, fair chance, passwords, world clock, QR codes."""
from __future__ import annotations

import ast
import math
import operator
import re
import secrets
import string
import threading
from datetime import datetime
from zoneinfo import ZoneInfo

from alfred import guard
from alfred.tools import A, B, I, S, ToolContext, ToolError, arg_bool, arg_int, arg_str, tool

_OPS = {
    ast.Add: operator.add, ast.Sub: operator.sub, ast.Mult: operator.mul,
    ast.Div: operator.truediv, ast.FloorDiv: operator.floordiv, ast.Mod: operator.mod,
    ast.USub: operator.neg, ast.UAdd: operator.pos,
}
_FUNCS = {
    "sqrt": math.sqrt, "sin": math.sin, "cos": math.cos, "tan": math.tan, "log": math.log,
    "log10": math.log10, "ln": math.log, "exp": math.exp, "abs": abs, "round": round,
    "min": min, "max": max, "radians": math.radians, "degrees": math.degrees,
    "floor": math.floor, "ceil": math.ceil,
}
_NAMES = {"pi": math.pi, "e": math.e}


def evaluate(expression: str) -> float:
    """Arithmetic only: numbers, operators and the functions above. Never eval()."""
    text = expression.replace("^", "**").replace("×", "*").replace("÷", "/").replace("−", "-")
    if len(text) > 300:
        raise ValueError("that expression is too long")
    if not re.search(r"min|max|round|log", text, re.I):      # there a comma separates arguments
        text = re.sub(r"(?<=\d),(?=\d)", "", text)
    # "200 + 10%" means ten percent of the 200, as on any pocket calculator.
    text = re.sub(r"^(.+?)\s*([+-])\s*(\d+(?:\.\d+)?)\s*%\s*$", r"(\1)*(1\2\3/100)", text)
    text = re.sub(r"(\d+(?:\.\d+)?)\s*%\s*of\b", r"(\1/100)*", text, flags=re.I)
    text = re.sub(r"(\d+(?:\.\d+)?)\s*%(?!\s*[\w(.])", r"(\1/100)", text)

    def walk(node: ast.AST) -> float:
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

    result = walk(ast.parse(text.strip(), mode="eval").body)
    if isinstance(result, complex):
        raise ValueError("that has no real answer")
    if isinstance(result, float) and not math.isfinite(result):
        raise ValueError("that number is too large")
    return result


# unit -> (kind, size in the kind's base unit)
_UNITS = {
    "mm": ("length", .001), "cm": ("length", .01), "m": ("length", 1), "km": ("length", 1000),
    "in": ("length", .0254), "ft": ("length", .3048), "yd": ("length", .9144),
    "mi": ("length", 1609.344), "nmi": ("length", 1852),
    "mg": ("weight", 1e-6), "g": ("weight", .001), "kg": ("weight", 1), "tonne": ("weight", 1000),
    "oz": ("weight", .028349523125), "lb": ("weight", .45359237), "st": ("weight", 6.35029318),
    "ml": ("volume", .001), "l": ("volume", 1), "tsp": ("volume", .00492892159375),
    "tbsp": ("volume", .01478676478125), "cup": ("volume", .2365882365),
    "floz": ("volume", .0295735295625), "pint": ("volume", .473176473),
    "gal": ("volume", 3.785411784),
    "sqm": ("area", 1), "sqft": ("area", .09290304), "acre": ("area", 4046.8564224),
    "hectare": ("area", 10000), "cent": ("area", 40.468564224), "sqkm": ("area", 1e6),
    "sqmi": ("area", 2589988.110336),
    "m/s": ("speed", 1), "km/h": ("speed", 1 / 3.6), "mph": ("speed", .44704),
    "knot": ("speed", 1852 / 3600),
    "s": ("time", 1), "min": ("time", 60), "h": ("time", 3600), "day": ("time", 86400),
    "week": ("time", 604800),
    "b": ("data", 1), "kb": ("data", 1e3), "mb": ("data", 1e6), "gb": ("data", 1e9),
    "tb": ("data", 1e12),
    "j": ("energy", 1), "kj": ("energy", 1000), "cal": ("energy", 4.184), "kcal": ("energy", 4184),
    "wh": ("energy", 3600), "kwh": ("energy", 3.6e6),
}
_ALIASES = {
    "inch": "in", "inches": "in", "foot": "ft", "feet": "ft", "yard": "yd", "mile": "mi",
    "metre": "m", "meter": "m", "centimetre": "cm", "centimeter": "cm", "millimetre": "mm",
    "millimeter": "mm", "kilometre": "km", "kilometer": "km", "gram": "g", "kilogram": "kg",
    "kilo": "kg", "pound": "lb", "lbs": "lb", "ounce": "oz", "stone": "st", "litre": "l",
    "liter": "l", "millilitre": "ml", "milliliter": "ml", "gallon": "gal", "teaspoon": "tsp",
    "tablespoon": "tbsp", "fl oz": "floz", "kph": "km/h", "kmh": "km/h", "second": "s",
    "sec": "s", "minute": "min", "hour": "h", "hr": "h", "calorie": "kcal", "celsius": "c",
    "fahrenheit": "f", "kelvin": "k", "square foot": "sqft", "square feet": "sqft",
    "sq ft": "sqft", "square metre": "sqm", "square meter": "sqm", "sq m": "sqm", "m2": "sqm",
    "ft2": "sqft", "square km": "sqkm", "square mile": "sqmi",
}
_TEMPS = ("c", "f", "k")


def _unit(name: str) -> str:
    u = name.strip().lower().replace("°", "").strip()
    for candidate in (u, u.removesuffix("s")):
        found = _ALIASES.get(candidate, candidate)
        if found in _UNITS or found in _TEMPS:
            return found
    raise ValueError(f"I do not know the unit '{name}'")


def convert(value: float, src: str, dst: str) -> float:
    a, b = _unit(src), _unit(dst)
    if a in _TEMPS and b in _TEMPS:
        kelvin = {"c": value + 273.15, "f": (value - 32) * 5 / 9 + 273.15, "k": value}[a]
        return {"c": kelvin - 273.15, "f": (kelvin - 273.15) * 9 / 5 + 32, "k": kelvin}[b]
    if a not in _UNITS or b not in _UNITS or _UNITS[a][0] != _UNITS[b][0]:
        raise ValueError(f"{src} and {dst} do not measure the same thing")
    return value * _UNITS[a][1] / _UNITS[b][1]


def show(n: float) -> str:
    if isinstance(n, int) or (abs(n) < 1e15 and n == int(n)):
        return f"{int(n):,}"
    return f"{n:,.6g}" if abs(n) < 1000 else f"{n:,.2f}"


@tool(
    name="calculate",
    description="Exact arithmetic, percentages and unit conversion (length, weight, volume, "
                "area, speed, time, temperature, data, energy). Always use it for sums beyond "
                "trivial ones instead of working them out yourself. For money between "
                "currencies use convert_currency.",
    params={
        "expression": S("e.g. '18% of 2450', '(3+4)*sqrt(16)', or just the amount to convert."),
        "from_unit": S("For a conversion, e.g. 'feet'."),
        "to_unit": S("For a conversion, e.g. 'cm'."),
    },
    required=["expression"],
)
def calculate(args: dict, ctx: ToolContext) -> str:
    expression = arg_str(args, "expression")
    src, dst = arg_str(args, "from_unit"), arg_str(args, "to_unit")
    try:
        value = evaluate(expression)
        if src and dst:
            return f"{show(value)} {src} = {show(convert(value, src, dst))} {dst}"
        return f"{expression} = {show(value)}"
    except ZeroDivisionError:
        return "That divides by zero."
    except SyntaxError:
        return f"I could not read '{expression[:80]}' as a sum."
    except (ValueError, OverflowError, TypeError, RecursionError) as e:
        return f"I cannot work that out: {e}."


_rng = secrets.SystemRandom()
_KINDS = ("coin", "dice", "number", "choose", "order", "teams")


@tool(
    name="random_pick",
    description="Real chance, never make a result up: 'flip a coin', 'roll two dice', 'pick "
                "one of these', 'who goes first', 'split us into two teams'.",
    params={
        "kind": S("coin | dice | number | choose | order | teams"),
        "options": A("choose, order, teams: the names or options."),
        "count": I("How many coins, dice, picks or teams. Default 1."),
        "low": I("number: the lowest. Default 1."),
        "high": I("number: the highest (default 100). dice: the sides (default 6)."),
    },
    required=["kind"],
)
def random_pick(args: dict, ctx: ToolContext) -> str:
    kind = arg_str(args, "kind").lower()
    if kind not in _KINDS:
        return "Unknown kind. Use coin, dice, number, choose, order or teams."
    raw = args.get("options") or []
    options = [str(o).strip() for o in (raw.split(",") if isinstance(raw, str) else raw)
               if str(o).strip()]
    count = arg_int(args, "count", 2 if kind == "teams" else 1)
    low, high = arg_int(args, "low", 1), arg_int(args, "high", 6 if kind == "dice" else 100)
    if not 1 <= count <= 100:
        return "Between 1 and 100 at a time."
    if kind == "coin":
        return ", ".join(_rng.choice(("heads", "tails")) for _ in range(count)) + "."
    if kind in ("dice", "number"):
        if kind == "dice":
            low = 1
        low, high = min(low, high), max(low, high)
        rolls = [_rng.randint(low, high) for _ in range(count)]
        total = f". Total {sum(rolls)}." if kind == "dice" and count > 1 else "."
        return ", ".join(map(str, rolls)) + total
    if len(options) < 2:
        return "Between which options?"
    _rng.shuffle(options)
    if kind == "order":
        return ", ".join(options) + "."
    if count > len(options):
        return f"There are only {len(options)} to pick from."
    if kind == "teams":
        return "\n".join(f"Team {i + 1}: {', '.join(options[i::count])}" for i in range(count))
    return ", ".join(options[:count]) + "."


CLEAR_AFTER_S = 90
_SYMBOLS = "!#$%&*+-=?@_"
_timer: threading.Timer | None = None
_timer_lock = threading.Lock()


def _clear_clipboard(pw: str) -> None:
    import pyperclip
    try:
        if pyperclip.paste() == pw:
            pyperclip.copy("")
    except Exception:    # the clipboard may be gone at shutdown; nothing useful to say
        pass


@tool(
    name="make_password",
    description="Makes a strong random password and puts it on the clipboard without "
                "showing it. Never invent one yourself.",
    params={
        "length": I("12 to 32. Default 20."),
        "symbols": B("False if the site does not allow symbols."),
    },
)
def make_password(args: dict, ctx: ToolContext) -> str:
    global _timer
    import pyperclip
    length = min(max(arg_int(args, "length", 20), 12), 32)
    groups = [string.ascii_lowercase, string.ascii_uppercase, string.digits]
    if arg_bool(args, "symbols", True):
        groups.append(_SYMBOLS)
    letters = "".join(groups)
    while True:
        pw = "".join(secrets.choice(letters) for _ in range(length))
        if all(set(g) & set(pw) for g in groups):
            break
    try:
        pyperclip.copy(pw)
    except Exception as e:
        # only the exception's class: its text could quote what was being copied
        raise ToolError(f"I could not reach the clipboard ({type(e).__name__}).") from None
    with _timer_lock:    # one timer: a newer password replaces the pending clear
        if _timer is not None:
            _timer.cancel()
        _timer = threading.Timer(CLEAR_AFTER_S, _clear_clipboard, (pw,))
        _timer.daemon = True
        _timer.start()
    return (f"A new password of {length} characters is on the clipboard. I have not kept it: "
            f"paste it and save it in the password manager now. The clipboard is cleared in "
            f"{CLEAR_AFTER_S} seconds.")


def _zone(name: str) -> ZoneInfo:
    try:
        return ZoneInfo(name.strip().replace(" ", "_"))
    except Exception:
        raise ValueError(f"'{name}' is not a time zone name such as Asia/Dubai") from None


@tool(
    name="world_clock",
    description="The current time in other places, or what one time means elsewhere ('what "
                "is 6 pm here in London', 'a time that suits Dubai and New York').",
    params={
        "zones": A("IANA zones you derive from the places named, e.g. ['Asia/Dubai', "
                   "'America/New_York']."),
        "time": S("HH:MM, 24-hour, to convert. Leave out for now."),
        "date": S("YYYY-MM-DD for that time. Default today."),
        "from_zone": S("IANA zone the time is in. Default: this computer's."),
    },
    required=["zones"],
)
def world_clock(args: dict, ctx: ToolContext) -> str:
    raw = args.get("zones") or []
    zones = [str(z).strip() for z in (raw.split(",") if isinstance(raw, str) else raw)
             if str(z).strip()]
    if not zones:
        return "Which place?"
    at, date, origin = arg_str(args, "time"), arg_str(args, "date"), arg_str(args, "from_zone")
    try:
        home = _zone(origin) if origin else None
        moment = datetime.now(home) if home else datetime.now().astimezone()
        if at:
            day = datetime.strptime(date, "%Y-%m-%d") if date else moment
            clock = datetime.strptime(at, "%H:%M")
            moment = datetime(day.year, day.month, day.day, clock.hour, clock.minute, tzinfo=home)
            if home is None:
                moment = moment.astimezone()
        lines = [f"{moment:%H:%M %A} {'in ' + origin if home else 'here'} is:" if at else "Now:"]
        for z in zones:
            there = moment.astimezone(_zone(z))
            hours = (there.utcoffset() - moment.utcoffset()).total_seconds() / 3600
            gap = (f"{abs(hours):g} hours {'ahead' if hours > 0 else 'behind'}" if hours
                   else "same time")
            lines.append(f"{z.split('/')[-1].replace('_', ' ')}: {there:%H:%M, %A %d %B} ({gap})")
        return "\n".join(lines)
    except ValueError as e:
        return f"I could not work out that time: {e}."


def _wifi(ssid: str, password: str) -> str:
    def esc(s: str) -> str:
        return re.sub(r'([\\;,:"])', r"\\\1", s)
    secret = f"P:{esc(password)};" if password else ""
    return f"WIFI:T:{'WPA' if password else 'nopass'};S:{esc(ssid)};{secret};"


@tool(
    name="qr_code",
    description="Makes a QR code for a link, a text or a Wi-Fi network guests can join, "
                "shows it and saves the picture.",
    params={
        "text": S("The link or text."),
        "label": S("Short name for the picture."),
        "wifi_name": S("For Wi-Fi: the network's name, exactly."),
        "wifi_password": S("For Wi-Fi: its password, exactly. Leave out for an open network."),
    },
)
def qr_code(args: dict, ctx: ToolContext) -> str:
    import qrcode
    from alfred.bus import ShowImage
    ssid = arg_str(args, "wifi_name")
    # the password is taken unstripped: a space can be part of it
    content = _wifi(ssid, str(args.get("wifi_password") or "")) if ssid else arg_str(args, "text")
    if not content:
        return "What should the code contain?"
    label = f"Wi-Fi {ssid}" if ssid else arg_str(args, "label") or content
    slug = re.sub(r"\W+", "-", re.sub(r"^https?://", "", label)).strip("-")[:40] or "code"
    path = guard.check_write(guard.resolve("documents") / "Alfred QR codes" / f"{slug}.png")
    try:
        path.parent.mkdir(parents=True, exist_ok=True)
        qrcode.make(content).save(path)
    except (qrcode.exceptions.DataOverflowError, ValueError):
        return "That is too long for a QR code."
    except OSError as e:
        return f"I could not save the code: {e.strerror or 'the disk refused'}."
    ctx.bus.publish(ShowImage(str(path), label[:60]))
    return (f"The code for {label[:60]} is on screen and saved as {path.name} in Documents, "
            f"Alfred QR codes.")
