use super::*;

// A pair of pixel rows per terminal cell keeps the mascot square in a monospace font.
const CAT: [&str; 12] = [
    "  ##          ##  ",
    "  ###        ###  ",
    "  #+##      ##+#  ",
    "  #++########++#  ",
    " ################ ",
    " ################ ",
    " ####  ####  #### ",
    " ####  ####  #### ",
    " ######....###### ",
    " +###...++...###+ ",
    "  ++##......##++  ",
    "    ++++++++++    ",
];
const TYPE: [&str; 10] = [
    "##    ## ######  #####  ##    ## ###### #### ##   ##",
    "###  ### ###### ####### ##    ## ###### #### ##  ## ",
    "######## ##     ##   ## ##    ## ##      ##  ## ##  ",
    "## ## ## ##     ##   ## ##    ## ##      ##  ####   ",
    "## ## ## ###### ##   ## ## ## ## #####   ##  ###    ",
    "##    ## ###### ##   ## ## ## ## #####   ##  ####   ",
    "##    ## ##     ##   ## ## ## ## ##      ##  ## ##  ",
    "##    ## ##     ##   ## ######## ##      ##  ##  ## ",
    "##    ## ###### ####### ###  ### ##     #### ##   ##",
    "##    ## ######  #####  ##    ## ##     #### ##   ##",
];
fn pixel(c: u8, ink: Color) -> Color {
    match c {
        b'#' => ink,
        b'+' => Color::Rgb(206, 126, 75),
        b'.' => Color::Rgb(255, 231, 196),
        _ => BG,
    }
}
fn stripe(a: &str, b: &str, ink: Color) -> Vec<Span<'static>> {
    a.bytes()
        .zip(b.bytes())
        .map(|(top, bottom)| {
            let (fg, bg) = (pixel(top, ink), pixel(bottom, ink));
            // Keep the silhouette intact when the terminal suppresses color.
            match (fg, bg) {
                (BG, BG) => Span::raw(" "),
                (BG, lower) => Span::raw("▄").fg(lower),
                (upper, BG) => Span::raw("▀").fg(upper),
                (upper, lower) if upper == lower => Span::raw("█").fg(upper),
                (upper, lower) => Span::raw("▀").fg(upper).bg(lower),
            }
        })
        .collect()
}
pub fn logo(width: u16) -> Vec<Line<'static>> {
    let wide = width >= 74;
    let mut lines = vec![];
    for y in 0..6 {
        let mut cells = stripe(CAT[y * 2], CAT[y * 2 + 1], GOLD);
        if wide {
            cells.push(Span::raw("   "));
            if y == 0 {
                cells.push(Span::raw(" ".repeat(TYPE[0].len())));
            } else {
                let shade = match y {
                    5 => Color::Rgb(181, 180, 181),
                    4 => Color::Rgb(212, 211, 211),
                    _ => INK,
                };
                cells.extend(stripe(TYPE[y * 2 - 2], TYPE[y * 2 - 1], shade));
            }
        }
        lines.push(Line::from(cells).centered())
    }
    if !wide {
        lines.push(Line::from("M E O W F I K").bold().centered())
    }
    lines
}
