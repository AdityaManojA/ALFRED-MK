//! What show_on_screen turns in space: molecules and wire models, built in or sent by the model.
use alfred_core::marks::{Body, plain_line};
use alfred_core::{Args, Res, bail};

type Point = [f32; 3];
/// From, to, and how many bonds.
type Line = (usize, usize, u8);

const MAX_POINTS: usize = 200;
const MAX_LINES: usize = 400;
const MAX_ATOMS: usize = 60;
const SHAPES: [&str; 11] = [
    "cube",
    "pyramid",
    "sphere",
    "cylinder",
    "cone",
    "torus",
    "tetrahedron",
    "octahedron",
    "dodecahedron",
    "icosahedron",
    "hexahedron",
];
/// In the order of the periodic table.
const ELEMENTS: &str = "H He Li Be B C N O F Ne Na Mg Al Si P S Cl Ar K Ca Sc Ti V Cr Mn Fe Co Ni Cu Zn Ga Ge \
    As Se Br Kr Rb Sr Y Zr Nb Mo Tc Ru Rh Pd Ag Cd In Sn Sb Te I Xe Cs Ba La Ce Pr Nd Pm Sm Eu Gd Tb Dy Ho Er \
    Tm Yb Lu Hf Ta W Re Os Ir Pt Au Hg Tl Pb Bi Po At Rn Fr Ra Ac Th Pa U Np Pu Am Cm Bk Cf Es Fm Md No Lr Rf \
    Db Sg Bh Hs Mt Ds Rg Cn Nh Fl Mc Lv Ts Og";
/// (names, formula, structure). The structure is SMILES without its finer points: hydrogen is left out,
/// and an atom in brackets gets none.
const MOLECULES: [(&str, &str, &str); 40] = [
    ("water", "H2O", "O"),
    ("carbon dioxide", "CO2", "O=C=O"),
    ("methane", "CH4", "C"),
    ("ammonia", "NH3", "N"),
    ("ethanol|alcohol|ethyl alcohol", "C2H5OH", "CCO"),
    ("glucose|sugar|dextrose", "C6H12O6", "OCC1OC(O)C(O)C(O)C1O"),
    ("benzene", "C6H6", "C1=CC=CC=C1"),
    ("caffeine", "C8H10N4O2", "CN1C=NC2=C1C(=O)N(C(=O)N2C)C"),
    ("table salt|salt|sodium chloride", "NaCl", "[Na][Cl]"),
    ("oxygen", "O2", "O=O"),
    ("hydrogen", "H2", "[H][H]"),
    ("nitrogen", "N2", "N#N"),
    ("ozone", "O3", "O=[O][O]"),
    ("carbon monoxide", "CO", "[C]#[O]"),
    ("hydrogen peroxide", "H2O2", "OO"),
    ("hydrogen chloride|hydrochloric acid", "HCl", "Cl"),
    ("hydrogen sulfide", "H2S", "S"),
    ("sulfur dioxide", "SO2", "O=S=O"),
    ("sulfuric acid", "H2SO4", "O=S(=O)(O)O"),
    ("nitric acid", "HNO3", "ON(=O)=O"),
    ("nitrous oxide|laughing gas", "N2O", "N#N=O"),
    ("methanol|methyl alcohol", "CH3OH", "CO"),
    ("formaldehyde", "CH2O", "C=O"),
    ("acetic acid|vinegar", "CH3COOH", "CC(=O)O"),
    ("acetone", "C3H6O", "CC(=O)C"),
    ("ethane", "C2H6", "CC"),
    ("propane", "C3H8", "CCC"),
    ("butane", "C4H10", "CCCC"),
    ("ethylene|ethene", "C2H4", "C=C"),
    ("acetylene|ethyne", "C2H2", "C#C"),
    ("urea", "CH4N2O", "NC(=O)N"),
    ("glycine", "C2H5NO2", "NCC(=O)O"),
    ("glycerol|glycerin|glycerine", "C3H8O3", "OCC(O)CO"),
    ("toluene", "C7H8", "CC1=CC=CC=C1"),
    ("phenol", "C6H6O", "OC1=CC=CC=C1"),
    ("chloroform", "CHCl3", "ClC(Cl)Cl"),
    ("aspirin|acetylsalicylic acid", "C9H8O4", "CC(=O)OC1=CC=CC=C1C(=O)O"),
    ("paracetamol|acetaminophen", "C8H9NO2", "CC(=O)NC1=CC=C(O)C=C1"),
    ("vitamin c|ascorbic acid", "C6H8O6", "OCC(O)C1OC(=O)C(O)=C1O"),
    ("dopamine", "C8H11NO2", "NCCC1=CC(O)=C(O)C=C1"),
];

/// The atoms and bonds, or the points and edges, that `args` ask for; and the name of a molecule that came
/// from the table.
pub(crate) fn body(action: &str, args: &Args) -> Res<(Body, Vec<String>)> {
    let (points, links) = (args.list("points"), args.list("links"));
    let asked = plain_line(&args.str("shape"), 60);
    let asked = if asked.is_empty() { plain_line(&args.str("title"), 60) } else { asked };
    if action == "molecule" {
        return molecule(&asked, &points, &links);
    }
    let (points, lines) = if !points.is_empty() {
        if points.len() > MAX_POINTS {
            bail!("{} points are too many; use at most {MAX_POINTS}.", points.len());
        }
        let points = points.iter().map(|p| place(p)).collect::<Res<Vec<_>>>()?;
        let lines = read_links(&links, points.len(), false)?;
        if lines.is_empty() {
            bail!("Tell me in links which points are joined, like '0-1'.");
        }
        (points, lines)
    } else if let Some(built_in) = shape(&bare(&asked).to_lowercase()) {
        built_in
    } else {
        bail!(
            "I have no built-in shape '{asked}'. Use one of {}, or send points like '0, 0, 1' and links like \
             '0-1'.",
            SHAPES.join(", ")
        );
    };
    let points = fitted(points);
    if points.iter().all(|p| p == &points[0]) {
        bail!("All the points are in one place.");
    }
    Ok((Body::Model { points, names: vec![], lines }, vec![]))
}
/// The name without the words that do not change what it is.
fn bare(asked: &str) -> String {
    let extra = ["a", "an", "the", "molecule", "model", "3d", "wireframe", "regular"];
    let words = asked.split_whitespace().filter(|w| !extra.contains(&w.to_lowercase().as_str()));
    words.collect::<Vec<_>>().join(" ")
}
fn molecule(asked: &str, atoms: &[String], links: &[String]) -> Res<(Body, Vec<String>)> {
    let bare = bare(asked);
    let by_name = || MOLECULES.iter().find(|m| m.0.split('|').any(|n| n.eq_ignore_ascii_case(&bare)));
    // What was sent counts, whatever it is called.
    let known = if atoms.is_empty() { by_name().or_else(|| by_formula(&bare)) } else { None };
    let (names, lines) = if let Some(m) = known {
        structure(m.2)
    } else if atoms.is_empty() {
        bail!(
            "I have no built-in molecule '{asked}'. Send every atom with its hydrogens in points, like 'C', \
             and the bonds in links, like '0-1' or '0-2=2' for a double one."
        );
    } else {
        if atoms.len() > MAX_ATOMS {
            bail!("{} atoms are too many to read; use at most {MAX_ATOMS}.", atoms.len());
        }
        let known = |a: &String| match ELEMENTS.split_whitespace().find(|e| e.eq_ignore_ascii_case(a.trim()))
        {
            Some(e) => Ok(e.to_owned()),
            None => bail!("'{}' is no element. Write one symbol for each atom, like 'C'.", plain_line(a, 20)),
        };
        let names = atoms.iter().map(known).collect::<Res<Vec<_>>>()?;
        let lines = read_links(links, names.len(), true)?;
        let alone = |i: &usize| names.len() > 1 && !lines.iter().any(|l| l.0 == *i || l.1 == *i);
        if let Some(i) = (0..names.len()).find(alone) {
            bail!("Atom {i} ({}) has no bond in links. The first atom is 0.", names[i]);
        }
        (names, lines)
    };
    let called = known.and_then(|m| m.0.split('|').next()).map(str::to_owned);
    Ok((Body::Model { points: fitted(arrange(&names, &lines)), names, lines }, called.into_iter().collect()))
}

/// "1, 2, 3", "1 2 3" and "[1,2,3]".
fn place(text: &str) -> Res<Point> {
    let text = text.replace('\u{2212}', "-");
    let parts = text.split(|c: char| c.is_whitespace() || ",;[]()".contains(c)).filter(|p| !p.is_empty());
    let all: Vec<f32> = parts.map(|p| p.parse().unwrap_or(f32::NAN)).collect();
    match all[..] {
        [x, y, z] if all.iter().all(|v| v.abs() < 1e6) => Ok([x, y, z]),
        _ => bail!("'{}' is no point. Write three numbers, like '0, 0, 1'.", plain_line(&text, 40)),
    }
}
/// "0-1", and between atoms "0-1=2" for a double bond.
fn read_links(links: &[String], points: usize, bonds: bool) -> Res<Vec<Line>> {
    if links.len() > MAX_LINES {
        bail!("{} links are too many; use at most {MAX_LINES}.", links.len());
    }
    let mut lines: Vec<Line> = vec![];
    for link in links {
        let shown = plain_line(link, 40);
        let (ends, order) = link.split_once('=').filter(|_| bonds).unwrap_or((link, "1"));
        let parts = ends.split(|c: char| !c.is_ascii_digit()).filter(|p| !p.is_empty());
        let numbers: Vec<usize> = parts.map(|p| p.parse().unwrap_or(usize::MAX)).collect();
        let [a, b] = numbers[..] else {
            bail!("'{shown}' is no link. Write two numbers, like '0-1'.");
        };
        let Some(order) = order.trim().parse().ok().filter(|n| (1..=3).contains(n)) else {
            bail!("'{shown}': a bond is single, double or triple: 1, 2 or 3.");
        };
        if a.max(b) >= points {
            bail!("'{shown}' names a point that is not there: they count from 0 to {}.", points.max(1) - 1);
        }
        if a == b {
            bail!("'{shown}' joins a point with itself.");
        }
        if !lines.iter().any(|l| (l.0, l.1) == (a, b) || (l.0, l.1) == (b, a)) {
            lines.push((a, b, order));
        }
    }
    Ok(lines)
}
/// Around the origin, and none further from it than 1.
fn fitted(mut points: Vec<Point>) -> Vec<Point> {
    for k in 0..3 {
        let (low, high) = points.iter().fold((f32::MAX, f32::MIN), |(a, b), p| (a.min(p[k]), b.max(p[k])));
        points.iter_mut().for_each(|p| p[k] -= (low + high) / 2.0);
    }
    let far = points.iter().map(|p| length(*p)).fold(0.0, f32::max);
    if far > 0.0 {
        points.iter_mut().flatten().for_each(|v| *v /= far);
    }
    points
}

// ---- shapes ----
fn shape(name: &str) -> Option<(Vec<Point>, Vec<Line>)> {
    let arc = |i: usize, n: usize| (std::f32::consts::TAU * i as f32 / n as f32).sin_cos();
    let golden = (1.0 + 5f32.sqrt()) / 2.0;
    Some(match name {
        "pyramid" | "square pyramid" => turned(&[(1.0, 0.0), (0.0, 1.2)], 4, false),
        "cone" => turned(&[(1.0, 0.0), (0.0, 2.0)], 24, false),
        "cylinder" => turned(&[(1.0, 0.0), (1.0, 2.0)], 24, false),
        "sphere" => {
            let ring = |i: usize| (if i.is_multiple_of(8) { 0.0 } else { arc(i, 16).0 }, arc(i, 16).1);
            turned(&(0..=8).map(ring).collect::<Vec<_>>(), 16, false)
        }
        "torus" => {
            let ring = |i: usize| (1.0 + 0.4 * arc(i, 8).1, 0.4 * arc(i, 8).0);
            turned(&(0..8).map(ring).collect::<Vec<_>>(), 24, true)
        }
        "tetrahedron" => {
            let half = corners([1.0; 3]).into_iter().filter(|p| p.iter().product::<f32>() > 0.0);
            nearest(half.collect())
        }
        "cube" | "hexahedron" => nearest(corners([1.0; 3])),
        "octahedron" => nearest(corners([1.0, 0.0, 0.0])),
        "icosahedron" => nearest(corners([0.0, 1.0, golden])),
        "dodecahedron" => nearest([corners([1.0; 3]), corners([0.0, 1.0 / golden, golden])].concat()),
        _ => return None,
    })
}
/// `profile` ((radius, height), from one end to the other) turned around the upright axis in `n` steps.
fn turned(profile: &[(f32, f32)], n: usize, closed: bool) -> (Vec<Point>, Vec<Line>) {
    let (mut points, mut lines): (Vec<Point>, _) = (vec![], vec![]);
    let mut rings: Vec<(usize, usize)> = vec![];
    for (r, y) in profile {
        let (first, count) = (points.len(), if *r == 0.0 { 1 } else { n });
        for i in 0..count {
            let (s, c) = (std::f32::consts::TAU * i as f32 / n as f32).sin_cos();
            points.push([r * c, *y, r * s]);
            if count > 1 {
                lines.push((first + i, first + (i + 1) % n, 1));
            }
        }
        rings.push((first, count));
    }
    if closed {
        rings.push(rings[0]);
    }
    for pair in rings.windows(2) {
        let ((a, many), (b, more)) = (pair[0], pair[1]);
        lines.extend((0..many.max(more)).map(|i| (a + i % many, b + i % more, 1)));
    }
    (points, lines)
}
/// `v` with every sign, and turned through the three axes.
fn corners(v: Point) -> Vec<Point> {
    let mut all: Vec<Point> = vec![];
    for i in 0..24 {
        let sign = |k: usize| if (i / 3) >> k & 1 == 0 { v[k] } else { -v[k] };
        let p = [sign(i % 3), sign((i + 1) % 3), sign((i + 2) % 3)];
        if !all.contains(&p) {
            all.push(p);
        }
    }
    all
}
/// Joins the points that are closest: in a regular solid these are its edges.
fn nearest(points: Vec<Point>) -> (Vec<Point>, Vec<Line>) {
    let pairs = || (0..points.len()).flat_map(|b| (0..b).map(move |a| (a, b)));
    let apart = |(a, b): (usize, usize)| length(minus(points[a], points[b]));
    let least = pairs().map(apart).fold(f32::MAX, f32::min);
    let lines = pairs().filter(|p| apart(*p) < least * 1.01).map(|(a, b)| (a, b, 1)).collect();
    (points, lines)
}

// ---- molecules ----
/// How often each element is in "CH3COOH"; None when it is no plain formula.
fn count(formula: &str) -> Option<Vec<(&'static str, usize)>> {
    let small =
        |c: char| if ('₀'..='₉').contains(&c) { (b'0' + (c as u32 - 0x2080) as u8) as char } else { c };
    let text: Vec<char> = formula.trim().chars().map(small).collect();
    let mut all: Vec<(&'static str, usize)> = vec![];
    let mut i = 0;
    while i < text.len() {
        let take = |from: usize, is: fn(&char) -> bool| text[from..].iter().take_while(|c| is(c)).count();
        let letters = 1 + take(i + 1, |c| c.is_ascii_lowercase());
        let symbol: String = text[i..i + letters].iter().collect();
        let element = ELEMENTS.split_whitespace().find(|e| *e == symbol)?;
        i += letters;
        let digits = take(i, |c| c.is_ascii_digit());
        let n: usize =
            if digits == 0 { 1 } else { text[i..i + digits].iter().collect::<String>().parse().ok()? };
        i += digits;
        match all.iter_mut().find(|e| e.0 == element) {
            Some(e) => e.1 = n.checked_add(e.1)?,
            None => all.push((element, n)),
        }
    }
    all.sort_unstable();
    (!all.is_empty()).then_some(all)
}
fn by_formula(asked: &str) -> Option<&'static (&'static str, &'static str, &'static str)> {
    let counts = count(asked);
    // "nacl" is no formula as it stands; "Co" is one, of cobalt.
    MOLECULES.iter().find(|m| match &counts {
        Some(_) => count(m.1) == counts,
        None => m.1.eq_ignore_ascii_case(asked),
    })
}
/// Reads the structures of the table, and only those: a test goes through all of them.
fn structure(smiles: &str) -> (Vec<String>, Vec<Line>) {
    let (mut names, mut lines, mut bare): (Vec<String>, Vec<Line>, Vec<bool>) = (vec![], vec![], vec![]);
    let (mut last, mut order, mut open) = (None, 1, vec![]);
    let mut rings = [None; 10];
    let mut text = smiles.chars().peekable();
    while let Some(c) = text.next() {
        match c {
            '(' => open.push(last),
            ')' => last = open.pop().flatten(),
            '=' => order = 2,
            '#' => order = 3,
            '1'..='9' => match (rings[c as usize - '0' as usize].take(), last) {
                (Some(a), Some(b)) => lines.push((a, b, std::mem::replace(&mut order, 1))),
                (_, at) => rings[c as usize - '0' as usize] = at,
            },
            ']' => {}
            _ => {
                let bracket = c == '[';
                let mut name = if bracket { text.next().unwrap_or('C') } else { c }.to_string();
                name.extend(text.next_if(char::is_ascii_lowercase));
                names.push(name);
                bare.push(bracket);
                let at = names.len() - 1;
                if let Some(a) = last {
                    lines.push((a, at, order));
                }
                (last, order) = (Some(at), 1);
            }
        }
    }
    for at in 0..names.len() {
        let has = bonds(&lines, at);
        let holds: &[u8] = match names[at].as_str() {
            _ if bare[at] => &[],
            "C" => &[4],
            "N" => &[3, 5],
            "O" => &[2],
            "S" => &[2, 4, 6],
            _ => &[1],
        };
        for _ in has..holds.iter().copied().find(|h| *h >= has).unwrap_or(has) {
            lines.push((at, names.len(), 1));
            names.push("H".into());
        }
    }
    (names, lines)
}
fn bonds(lines: &[Line], at: usize) -> u8 {
    lines.iter().filter(|l| l.0 == at || l.1 == at).fold(0, |sum, l| sum.saturating_add(l.2))
}
fn number(element: &str) -> usize {
    ELEMENTS.split_whitespace().position(|e| e == element).unwrap_or(0) + 1
}
/// In ångström, rounded: the picture is a sketch.
fn radius(element: &str) -> f32 {
    match number(element) {
        1..=2 => 0.31,
        3..=10 => 0.71,
        11..=18 => 1.04,
        _ => 1.3,
    }
}
/// Electrons in the outer shell; 0 where that says nothing about the shape.
fn outer(element: &str) -> usize {
    match number(element) {
        n @ 1..=2 => n,
        n @ 3..=10 => n - 2,
        n @ 11..=18 => n - 10,
        n @ 31..=36 => n - 28,
        n @ 49..=54 => n - 46,
        _ => 0,
    }
}

fn minus(a: Point, b: Point) -> Point {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
/// `a` and `by` times `b`.
fn plus(a: Point, b: Point, by: f32) -> Point {
    [a[0] + b[0] * by, a[1] + b[1] * by, a[2] + b[2] * by]
}
fn dot(a: Point, b: Point) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn length(a: Point) -> f32 {
    dot(a, a).sqrt()
}
fn unit(a: Point) -> Point {
    plus([0.0; 3], a, 1.0 / length(a).max(1e-6))
}
fn cross(a: Point, b: Point) -> Point {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
/// Moves two points towards the distance `want`.
fn pull(points: &mut [Point], (a, b): (usize, usize), want: f32, share: f32) {
    let way = minus(points[b], points[a]);
    let by = (length(way) - want) * share / 2.0;
    let way = unit(way);
    points[a] = plus(points[a], way, by);
    points[b] = plus(points[b], way, -by);
}

/// Where the atoms are, from the bonds alone: each bond has its length, the bonds of an atom spread as its
/// electron pairs do, and what hangs on a double bond lies in one plane.
// shortcut: no mirror forms and no exact angles, take measured coordinates once someone studies with it
fn arrange(names: &[String], lines: &[Line]) -> Vec<Point> {
    let n = names.len();
    let next: Vec<Vec<usize>> = (0..n)
        .map(|i| {
            lines
                .iter()
                .filter_map(|l| if l.0 == i { Some(l.1) } else { (l.1 == i).then_some(l.0) })
                .collect()
        })
        .collect();
    let double = |i: usize| lines.iter().any(|l| l.2 == 2 && (l.0 == i || l.1 == i));
    // Neighbours and lone pairs.
    let pairs: Vec<usize> = (0..n)
        .map(|i| {
            let lone = outer(&names[i]).saturating_sub(usize::from(bonds(lines, i))) / 2;
            let all = next[i].len() + lone;
            // Nitrogen beside a double bond is flat.
            if all == 4 && names[i] == "N" && next[i].iter().any(|j| double(*j)) { 3 } else { all }
        })
        .collect();
    let long =
        |l: &Line| (radius(&names[l.0]) + radius(&names[l.1])) * [1.0, 0.87, 0.78][usize::from(l.2) - 1];
    let mut fixed: Vec<((usize, usize), f32)> = lines.iter().map(|l| ((l.0, l.1), long(l))).collect();
    let bond =
        |a: usize, b: usize| lines.iter().find(|l| (l.0, l.1) == (a, b) || (l.0, l.1) == (b, a)).map(long);
    for (at, all) in next.iter().enumerate() {
        let cos = match pairs[at] {
            2 => -1.0,
            3 => -0.5,
            4 => -1.0 / 3.0,
            _ => continue, // these spread by themselves
        };
        for (i, a) in all.iter().enumerate() {
            for b in &all[..i] {
                if let (Some(x), Some(y), None) = (bond(at, *a), bond(at, *b), bond(*a, *b)) {
                    fixed.push(((*a, *b), (x * x + y * y - 2.0 * x * y * cos).sqrt()));
                }
            }
        }
    }

    // First everything as far apart as the steps between them: that leaves no knots.
    let mut steps = vec![vec![usize::MAX; n]; n];
    for (from, row) in steps.iter_mut().enumerate() {
        row[from] = 0;
        let mut queue = std::collections::VecDeque::from([from]);
        while let Some(i) = queue.pop_front() {
            for j in &next[i] {
                if row[*j] == usize::MAX {
                    row[*j] = row[i] + 1;
                    queue.push_back(*j);
                }
            }
        }
    }
    let start = |i: usize| {
        let (y, turn) = (1.0 - 2.0 * (i as f32 + 0.5) / n as f32, i as f32 * 2.4);
        let r = (1.0 - y * y).max(0.0).sqrt();
        [2.0 * r * turn.cos(), 2.0 * y, 2.0 * r * turn.sin()]
    };
    let mut points: Vec<Point> = (0..n).map(start).collect();
    let every: Vec<(usize, usize)> = (0..n).flat_map(|b| (0..b).map(move |a| (a, b))).collect();
    for _ in 0..200 {
        for p in &every {
            let far = steps[p.0][p.1];
            if far != usize::MAX {
                pull(&mut points, *p, far as f32 * 1.25, 0.6 / (far * far) as f32);
            }
        }
    }
    let room = |a: usize, b: usize| if names[a] == "H" || names[b] == "H" { 2.1 } else { 2.6 };
    let free: Vec<_> =
        every.into_iter().filter(|p| !fixed.iter().any(|f| f.0 == *p || f.0 == (p.1, p.0))).collect();
    for _ in 0..600 {
        for p in &free {
            if length(minus(points[p.0], points[p.1])) < room(p.0, p.1) {
                pull(&mut points, *p, room(p.0, p.1), 0.05);
            }
        }
        for l in lines.iter().filter(|l| l.2 == 2 && pairs[l.0] == 3 && pairs[l.1] == 3) {
            flatten(&mut points, l.0, l.1, &next);
        }
        // Angles give way in a small ring, bonds do not: they come first in the list.
        for (i, (p, want)) in fixed.iter().enumerate().rev() {
            pull(&mut points, *p, *want, if i < lines.len() { 0.8 } else { 0.4 });
        }
    }
    facing(points)
}
/// The longest way across lies level and the widest side to the front: flat ones are not seen edge-on.
fn facing(points: Vec<Point>) -> Vec<Point> {
    let far = |all: &[Point]| all.iter().copied().max_by(|a, b| length(*a).total_cmp(&length(*b)));
    let middle = points.iter().fold([0.0; 3], |sum, p| plus(sum, *p, 1.0 / points.len() as f32));
    let points: Vec<Point> = points.iter().map(|p| minus(*p, middle)).collect();
    let across = unit(far(&points).unwrap_or_default());
    let beside: Vec<Point> = points.iter().map(|p| plus(*p, across, -dot(*p, across))).collect();
    let up = far(&beside).unwrap_or_default();
    if length(up) < 1e-2 {
        return points.iter().map(|p| [dot(*p, across), 0.0, 0.0]).collect(); // all on one line
    }
    let (up, front) = (unit(up), cross(across, unit(up)));
    points.iter().map(|p| [dot(*p, across), dot(*p, up), dot(*p, front)]).collect()
}
/// Moves what hangs on both ends of the double bond towards one plane.
fn flatten(points: &mut [Point], a: usize, b: usize, next: &[Vec<usize>]) {
    let axis = unit(minus(points[b], points[a]));
    let side = |at: usize, other: usize| {
        let mut ends = next[at].iter().filter(|i| **i != other).map(|i| minus(points[*i], points[at]));
        let way = match (ends.next(), ends.next()) {
            (Some(x), Some(y)) => minus(x, y),
            (Some(x), None) => x,
            _ => return [0.0; 3],
        };
        unit(plus(way, axis, -dot(way, axis)))
    };
    let (one, two) = (side(a, b), side(b, a));
    let flat = unit(cross(axis, plus(one, two, if dot(one, two) < 0.0 { -1.0 } else { 1.0 })));
    for (at, other) in [(a, b), (b, a)] {
        for i in next[at].iter().filter(|i| **i != other) {
            let by = 0.15 * dot(minus(points[*i], points[at]), flat);
            points[*i] = plus(points[*i], flat, -by);
            points[at] = plus(points[at], flat, by);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::json;

    fn model(action: &str, args: alfred_core::Value) -> Result<(Vec<Point>, Vec<String>, Vec<Line>), String> {
        match body(action, &Args(args.as_object().unwrap().clone())) {
            Ok((Body::Model { points, names, lines }, _)) => Ok((points, names, lines)),
            Ok(_) => panic!(),
            Err(e) => Err(e.say),
        }
    }

    #[test]
    fn every_molecule_of_the_table_has_its_formula_and_a_sound_shape() {
        for (all, formula, smiles) in MOLECULES {
            let (names, lines) = structure(smiles);
            assert_eq!(count(&names.concat()), count(formula), "{all}");
            assert!(names.len() <= MAX_ATOMS && lines.iter().all(|l| (1..=3).contains(&l.2)));
            let points = arrange(&names, &lines);
            for (a, b, order) in &lines {
                let want = (radius(&names[*a]) + radius(&names[*b])) * [1.0, 0.87, 0.78][*order as usize - 1];
                let is = length(minus(points[*a], points[*b]));
                assert!((is / want - 1.0).abs() < 0.12, "{all}: bond {a}-{b} is {is}, not {want}");
            }
            for b in 0..names.len() {
                for a in 0..b {
                    let bonded = lines.iter().any(|l| (l.0, l.1) == (a, b) || (l.0, l.1) == (b, a));
                    let is = length(minus(points[a], points[b]));
                    assert!(bonded || is > 1.35, "{all}: {a} and {b} are {is} apart");
                }
            }
            for name in all.split('|') {
                let (points, ..) = model("molecule", json!({"shape": name})).unwrap();
                assert!(points.iter().all(|p| length(*p) <= 1.001), "{name}");
            }
        }
    }

    #[test]
    fn the_shapes_of_small_molecules_are_right() {
        let angle = |smiles: &str, a: usize, at: usize, b: usize| {
            let (names, lines) = structure(smiles);
            let p = arrange(&names, &lines);
            dot(unit(minus(p[a], p[at])), unit(minus(p[b], p[at]))).acos().to_degrees()
        };
        assert!((angle("O", 1, 0, 2) - 109.5).abs() < 3.0, "water is bent");
        let straight = angle("O=C=O", 0, 1, 2);
        assert!(straight > 175.0, "carbon dioxide is straight: {straight}");
        assert!((angle("O=S=O", 0, 1, 2) - 120.0).abs() < 3.0, "sulfur dioxide is bent");
        for flat in ["C1=CC=CC=C1", "C=C"] {
            let (names, lines) = structure(flat);
            let p = arrange(&names, &lines);
            let up = unit(cross(minus(p[1], p[0]), minus(p[names.len() - 1], p[0])));
            assert!(p.iter().all(|q| dot(minus(*q, p[0]), up).abs() < 0.15), "{flat} is flat: {p:?}");
            assert!(p.iter().all(|q| q[2].abs() < 0.2), "{flat} faces the front: {p:?}");
        }
    }

    #[test]
    fn a_molecule_is_found_by_name_or_formula() {
        for (asked, atoms) in [
            ("Water", 3),
            ("a water molecule", 3),
            ("an ethanol molecule", 9),
            ("The Caffeine molecule", 24),
            ("a CO2 molecule", 3),
            ("H₂O", 3),
            ("h2o", 3),
            ("C2H6O", 9),
            ("CH3CH2OH", 9),
            ("CO", 2),
            ("nacl", 2),
            ("Caffeine", 24),
        ] {
            let found = model("molecule", json!({"shape": asked})).unwrap();
            assert_eq!(found.1.len(), atoms, "{asked}");
        }
        assert_eq!(model("molecule", json!({"title": "Benzene"})).unwrap().1.len(), 12);
        for unknown in ["unobtainium", "Xq2", "", "Co", "heavy water", "C99999999999999999999999"] {
            assert!(model("molecule", json!({"shape": unknown})).unwrap_err().contains("no built-in"));
        }
    }

    #[test]
    fn atoms_and_bonds_that_are_sent_are_checked() {
        let send = |atoms: &[&str], links: &[&str]| {
            model("molecule", json!({"shape": "mine", "points": atoms, "links": links}))
        };
        let (points, names, lines) = send(&["c", "O", "H", "H"], &["0-1=2", "0-2", "0-3", "3-0"]).unwrap();
        assert_eq!((points.len(), names.concat()), (4, "COHH".to_owned()));
        assert_eq!(lines, [(0, 1, 2), (0, 2, 1), (0, 3, 1)]);
        // Another one with the formula of ethanol: what was sent counts.
        let ether = ["C", "O", "C", "H", "H", "H", "H", "H", "H"];
        let links = ["0-1", "1-2", "0-3", "0-4", "0-5", "2-6", "2-7", "2-8"];
        let sent = model("molecule", json!({"shape": "C2H6O", "points": ether, "links": links})).unwrap();
        assert_eq!(sent.1[1], "O");
        let sent = model("molecule", json!({"shape": "sugar", "points": ["C", "O"], "links": ["0-1"]}));
        assert_eq!(sent.unwrap().1, ["C", "O"]);
        // Six around one, and one alone.
        let six = ["0-1", "0-2", "0-3", "0-4", "0-5", "0-6"];
        let (p, ..) = send(&["S", "F", "F", "F", "F", "F", "F"], &six).unwrap();
        assert!((1..7).all(|a| (1..a).all(|b| length(minus(p[a], p[b])) > 1.2)), "{p:?}");
        assert!(send(&["He"], &[]).unwrap().0[0].iter().all(|v| v.is_finite()));
        for (atoms, links, why) in [
            (vec!["Xx", "H"], vec!["0-1"], "no element"),
            (vec!["C", "H"], vec!["0-1=4"], "single, double or triple"),
            (vec!["C", "H"], vec!["0-1=0"], "single, double or triple"),
            (vec!["C", "H"], vec!["0-2"], "from 0 to 1"),
            (vec!["C", "H"], vec!["1-1"], "with itself"),
            (vec!["C", "H"], vec!["one"], "no link"),
            (vec!["C", "H", "H"], vec!["0-1-2"], "no link"),
            (vec!["C", "H"], vec!["0-1="], "single, double or triple"),
            (vec!["C", "H"], vec!["0-1-99999999999999999999999"], "no link"),
            (vec!["C", "H", "H"], vec!["0-1"], "Atom 2 (H) has no bond"),
            (vec!["C"; 61], vec![], "at most 60"),
        ] {
            let said = send(&atoms, &links).unwrap_err();
            assert!(said.contains(why), "{said}");
        }
    }

    #[test]
    fn the_shapes_have_their_corners_and_edges() {
        for (name, points, lines) in [
            ("cube", 8, 12),
            ("pyramid", 5, 8),
            ("a square pyramid", 5, 8),
            ("Regular 3D wireframe cube", 8, 12),
            ("sphere", 114, 240),
            ("cylinder", 48, 72),
            ("cone", 25, 48),
            ("torus", 192, 384),
            ("tetrahedron", 4, 6),
            ("hexahedron", 8, 12),
            ("octahedron", 6, 12),
            ("dodecahedron", 20, 30),
            ("icosahedron", 12, 30),
        ] {
            let (p, names, l) = model("model", json!({"shape": name})).unwrap();
            assert_eq!((p.len(), l.len()), (points, lines), "{name}");
            assert!(names.is_empty() && p.len() <= MAX_POINTS && l.len() <= MAX_LINES);
            let far = p.iter().map(|p| length(*p)).fold(0.0, f32::max);
            assert!((far - 1.0).abs() < 1e-3, "{name} reaches {far}");
        }
    }

    #[test]
    fn points_and_edges_that_are_sent_are_checked() {
        let send = |points: alfred_core::Value, links: &[&str]| {
            model("model", json!({"title": "Mine", "points": points, "links": links}))
        };
        let (points, _, lines) =
            send(json!(["0, 0, 0", "10 0 0", [5, 8.5, -1e0]]), &["0-1", "1, 2"]).unwrap();
        assert!(points.iter().all(|p| length(*p) <= 1.001) && lines == [(0, 1, 1), (1, 2, 1)]);
        let (points, ..) = send(json!(["\u{2212}1, 0, 0", "(1, 0, 0)"]), &["0-1"]).unwrap();
        assert_eq!(points, [[-1.0, 0.0, 0.0], [1.0, 0.0, 0.0]]);
        for (points, links, why) in [
            (json!(["- 1, 0, 0"]), vec!["0-1"], "three numbers"),
            (json!(["1/2, 0"]), vec!["0-1"], "three numbers"),
            (json!(["0 0 0", "1 0 0", "1 1 0"]), vec!["0-1-2"], "no link"),
            (json!(["0 0 0", "1 0 0"]), vec!["0-1=2"], "no link"),
            (json!(["0 0"]), vec!["0-1"], "three numbers"),
            (json!(["0 0 inf"]), vec!["0-1"], "three numbers"),
            (json!(["0 0 1e30"]), vec!["0-1"], "three numbers"),
            (json!(["0 0 0", "1 1 1"]), vec![], "which points are joined"),
            (json!(["0 0 0", "1 1 1"]), vec!["0-7"], "from 0 to 1"),
            (json!(["1 1 1", "1 1 1"]), vec!["0-1"], "in one place"),
            (json!(vec!["0 0 0"; 201]), vec![], "at most 200"),
            (json!(["0 0 0", "1 1 1"]), vec!["0-1"; 401], "at most 400"),
        ] {
            let said = send(points, &links).unwrap_err();
            assert!(said.contains(why), "{said}");
        }
        // Another solid is not the one its name contains.
        for unknown in [
            "teapot",
            "hemisphere",
            "cuboctahedron",
            "truncated icosahedron",
            "triangular pyramid",
            "tesseract hypercube",
            "rhombic dodecahedron",
            "",
        ] {
            assert!(model("model", json!({"shape": unknown})).unwrap_err().contains("no built-in shape"));
        }
    }
}
