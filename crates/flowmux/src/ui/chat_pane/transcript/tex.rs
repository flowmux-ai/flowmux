// SPDX-License-Identifier: GPL-3.0-or-later

//! Math in answers, written in LaTeX, shown as Unicode text.
// ponytail: one line of text; fractions, roots and scripts are written inline, and matrices or
// aligned equations keep their source layout. A typeset view would need a web view per formula.

/// The Unicode text of a LaTeX formula.
pub(super) fn text(tex: &str) -> String {
    let chars: Vec<char> = tex.chars().collect();
    let mut at = 0;
    let text = sequence(&chars, &mut at, 0);
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Atoms up to the end or the `}` that closes the group being read.
fn sequence(chars: &[char], at: &mut usize, depth: u8) -> String {
    let mut text = String::new();
    while *at < chars.len() {
        if chars[*at] == '}' && depth > 0 {
            *at += 1;
            break;
        }
        text.push_str(&atom(chars, at, depth));
    }
    text
}

fn atom(chars: &[char], at: &mut usize, depth: u8) -> String {
    let Some(&c) = chars.get(*at) else {
        return String::new();
    };
    *at += 1;
    // Every nested read goes one level deeper, so chained scripts or commands cannot exhaust
    // the stack; past the limit the rest reads as plain text.
    if depth >= 32 {
        return c.to_string();
    }
    match c {
        '{' => sequence(chars, at, depth + 1),
        '^' | '_' => {
            let script = atom(chars, at, depth + 1);
            let table = if c == '^' { SUPERSCRIPTS } else { SUBSCRIPTS };
            let mapped: Option<String> = script
                .chars()
                .map(|c| table.iter().find(|(from, _)| *from == c).map(|(_, to)| *to))
                .collect();
            match mapped {
                Some(mapped) if !script.is_empty() => mapped,
                _ if script.chars().count() == 1 => format!("{c}{script}"),
                _ => format!("{c}({script})"),
            }
        }
        '\\' => command(chars, at, depth),
        '~' => " ".into(),
        '&' => " ".into(),
        c => c.to_string(),
    }
}

fn command(chars: &[char], at: &mut usize, depth: u8) -> String {
    let start = *at;
    while chars.get(*at).is_some_and(char::is_ascii_alphabetic) {
        *at += 1;
    }
    if *at == start {
        // A symbol after the backslash: an escaped brace, a space, or a line break.
        let Some(&c) = chars.get(*at) else {
            return String::new();
        };
        *at += 1;
        return match c {
            ',' | ';' | ':' | ' ' => " ".into(),
            '!' => String::new(),
            '\\' => "; ".into(),
            c => c.to_string(),
        };
    }
    let name: String = chars[start..*at].iter().collect();
    let mut argument = || atom(chars, at, depth + 1);
    let grouped = |text: String| {
        if text.chars().count() > 1 {
            format!("({text})")
        } else {
            text
        }
    };
    match name.as_str() {
        "frac" | "dfrac" | "tfrac" => {
            let over = grouped(argument());
            let under = grouped(argument());
            format!("{over}/{under}")
        }
        "sqrt" => format!("√{}", grouped(argument())),
        "text" | "mathrm" | "mathbf" | "mathit" | "mathsf" | "mathtt" | "operatorname"
        | "boldsymbol" | "mbox" => argument(),
        "left" | "right" | "big" | "Big" | "bigg" | "Bigg" | "displaystyle" | "limits" => {
            String::new()
        }
        "quad" | "qquad" => "  ".into(),
        _ => match SYMBOLS.iter().find(|(command, _)| *command == name) {
            Some((_, symbol)) => (*symbol).into(),
            // Function names such as `\sin` and `\log` read as themselves.
            None => name,
        },
    }
}

const SYMBOLS: &[(&str, &str)] = &[
    ("alpha", "α"),
    ("beta", "β"),
    ("gamma", "γ"),
    ("delta", "δ"),
    ("epsilon", "ε"),
    ("varepsilon", "ε"),
    ("zeta", "ζ"),
    ("eta", "η"),
    ("theta", "θ"),
    ("iota", "ι"),
    ("kappa", "κ"),
    ("lambda", "λ"),
    ("mu", "μ"),
    ("nu", "ν"),
    ("xi", "ξ"),
    ("pi", "π"),
    ("rho", "ρ"),
    ("sigma", "σ"),
    ("tau", "τ"),
    ("phi", "φ"),
    ("varphi", "φ"),
    ("chi", "χ"),
    ("psi", "ψ"),
    ("omega", "ω"),
    ("Gamma", "Γ"),
    ("Delta", "Δ"),
    ("Theta", "Θ"),
    ("Lambda", "Λ"),
    ("Xi", "Ξ"),
    ("Pi", "Π"),
    ("Sigma", "Σ"),
    ("Phi", "Φ"),
    ("Psi", "Ψ"),
    ("Omega", "Ω"),
    ("times", "×"),
    ("cdot", "·"),
    ("div", "÷"),
    ("pm", "±"),
    ("mp", "∓"),
    ("le", "≤"),
    ("leq", "≤"),
    ("ge", "≥"),
    ("geq", "≥"),
    ("ne", "≠"),
    ("neq", "≠"),
    ("approx", "≈"),
    ("equiv", "≡"),
    ("sim", "∼"),
    ("propto", "∝"),
    ("infty", "∞"),
    ("sum", "∑"),
    ("prod", "∏"),
    ("int", "∫"),
    ("oint", "∮"),
    ("partial", "∂"),
    ("nabla", "∇"),
    ("in", "∈"),
    ("notin", "∉"),
    ("subset", "⊂"),
    ("subseteq", "⊆"),
    ("supset", "⊃"),
    ("cup", "∪"),
    ("cap", "∩"),
    ("emptyset", "∅"),
    ("forall", "∀"),
    ("exists", "∃"),
    ("neg", "¬"),
    ("land", "∧"),
    ("lor", "∨"),
    ("to", "→"),
    ("rightarrow", "→"),
    ("leftarrow", "←"),
    ("Rightarrow", "⇒"),
    ("Leftarrow", "⇐"),
    ("leftrightarrow", "↔"),
    ("iff", "⇔"),
    ("implies", "⇒"),
    ("mapsto", "↦"),
    ("ldots", "…"),
    ("cdots", "⋯"),
    ("dots", "…"),
    ("circ", "∘"),
    ("degree", "°"),
    ("angle", "∠"),
    ("perp", "⊥"),
    ("parallel", "∥"),
    ("langle", "⟨"),
    ("rangle", "⟩"),
    ("lfloor", "⌊"),
    ("rfloor", "⌋"),
    ("lceil", "⌈"),
    ("rceil", "⌉"),
    ("hbar", "ℏ"),
    ("ell", "ℓ"),
    ("Re", "ℜ"),
    ("Im", "ℑ"),
    ("mathbb", ""),
];

const SUPERSCRIPTS: &[(char, char)] = &[
    ('0', '⁰'),
    ('1', '¹'),
    ('2', '²'),
    ('3', '³'),
    ('4', '⁴'),
    ('5', '⁵'),
    ('6', '⁶'),
    ('7', '⁷'),
    ('8', '⁸'),
    ('9', '⁹'),
    ('+', '⁺'),
    ('-', '⁻'),
    ('=', '⁼'),
    ('(', '⁽'),
    (')', '⁾'),
    ('n', 'ⁿ'),
    ('i', 'ⁱ'),
    ('T', 'ᵀ'),
    ('′', '′'),
];

const SUBSCRIPTS: &[(char, char)] = &[
    ('0', '₀'),
    ('1', '₁'),
    ('2', '₂'),
    ('3', '₃'),
    ('4', '₄'),
    ('5', '₅'),
    ('6', '₆'),
    ('7', '₇'),
    ('8', '₈'),
    ('9', '₉'),
    ('+', '₊'),
    ('-', '₋'),
    ('=', '₌'),
    ('(', '₍'),
    (')', '₎'),
    ('i', 'ᵢ'),
    ('j', 'ⱼ'),
    ('n', 'ₙ'),
    ('k', 'ₖ'),
    ('x', 'ₓ'),
];

#[cfg(test)]
mod tests {
    use super::text;

    #[test]
    fn formulas_read_as_unicode() {
        assert_eq!(text("E = mc^2"), "E = mc²");
        assert_eq!(
            text(r"x_{n+1} = x_n - \frac{f(x_n)}{f'(x_n)}"),
            "xₙ₊₁ = xₙ - (f(xₙ))/(f'(xₙ))"
        );
        assert_eq!(text(r"\frac{1}{2}"), "1/2");
        assert_eq!(text(r"\sqrt{a^2 + b^2}"), "√(a² + b²)");
        assert_eq!(text(r"\sum_{i=1}^{n} i \le \infty"), "∑ᵢ₌₁ⁿ i ≤ ∞");
        assert_eq!(text(r"\alpha \cdot \beta \to \Omega"), "α · β → Ω");
        // Scripts without a Unicode form stay readable.
        assert_eq!(text("e^{x y}"), "e^(x y)");
        assert_eq!(text("a_b"), "a_b");
        assert_eq!(text(r"\text{area} = \pi r^2"), "area = π r²");
        assert_eq!(text(r"\sin \theta"), "sin θ");
        // Unbalanced input ends without panicking.
        assert_eq!(text(r"\frac{1"), "1/");
        assert_eq!(text("{{{"), "");
    }

    #[test]
    fn deep_nesting_does_not_overflow() {
        for tex in [
            "^".repeat(200_000),
            r"\sqrt".repeat(200_000),
            "{".repeat(200_000),
        ] {
            text(&tex);
        }
    }
}
