/** The symbol preset a theme draws with, when it exposes one. */
export function symbolPreset(theme) {
    return "symbols" in theme ? theme.symbols.preset : theme.getSymbolPreset?.();
}
export function createSymbolTheme(theme) {
    if ("symbols" in theme) {
        const symbols = theme.symbols;
        return {
            cursor: symbols.symbol("nav.cursor") || "›",
            inputCursor: symbols.preset === "ascii" ? "|" : "▏",
            boxRound: symbols.box,
            boxSharp: symbols.sharp,
            table: symbols.sharp,
            quoteBorder: symbols.symbol("md.quoteBorder") || "│",
            hrChar: symbols.symbol("md.hrChar") || "─",
            colorSwatch: symbols.symbol("md.colorSwatch") || "■",
            spinnerFrames: [...symbols.activityFrames],
        };
    }
    return {
        cursor: theme.nav.cursor,
        inputCursor: theme.getSymbolPreset() === "ascii" ? "|" : "▏",
        boxRound: theme.boxRound,
        boxSharp: theme.boxSharp,
        table: theme.boxSharp,
        quoteBorder: theme.md.quoteBorder,
        hrChar: theme.md.hrChar,
        colorSwatch: theme.md.colorSwatch,
        spinnerFrames: [...theme.getSpinnerFrames("activity")],
    };
}
export function createMarkdownTheme(theme) {
    return {
        heading: (text) => theme.fg("mdHeading", text),
        link: (text) => theme.fg("mdLink", text),
        linkUrl: (text) => theme.fg("mdLinkUrl", text),
        code: (text) => theme.fg("mdCode", text),
        codeBlock: (text) => theme.fg("mdCodeBlock", text),
        codeBlockBorder: (text) => theme.fg("mdCodeBlockBorder", text),
        quote: (text) => theme.fg("mdQuote", text),
        quoteBorder: (text) => theme.fg("mdQuoteBorder", text),
        hr: (text) => theme.fg("mdHr", text),
        listBullet: (text) => theme.fg("mdListBullet", text),
        bold: (text) => theme.bold(text),
        italic: (text) => theme.italic(text),
        strikethrough: (text) => theme.strikethrough(text),
        underline: (text) => theme.underline(text),
        highlightCode: (code) => code.split("\n").map((line) => theme.fg("mdCodeBlock", line)),
        symbols: createSymbolTheme(theme),
    };
}
export function createSelectListTheme(theme) {
    return {
        selectedPrefix: (text) => theme.fg("accent", text),
        selectedText: (text) => theme.fg("accent", text),
        description: (text) => theme.fg("muted", text),
        scrollInfo: (text) => theme.fg("muted", text),
        noMatch: (text) => theme.fg("muted", text),
        symbols: createSymbolTheme(theme),
        hovered: (text) => theme.bg("selectedBg", text),
    };
}
