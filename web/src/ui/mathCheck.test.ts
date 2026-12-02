// @vitest-environment jsdom
// The allowlist over KaTeX's output (docs/web-client.md, "Math in prose").
// The corpus renders one formula per feature family and asserts that none of
// them reaches the fallback: it is the test that fails when a KaTeX upgrade
// emits an element, attribute or style property the lists do not name. The
// fail-closed tests hand the plugin's check subtrees KaTeX would not produce.

import rehypeKatex from "rehype-katex";
import { describe, expect, test } from "vitest";
import { KATEX_OPTIONS } from "./math.ts";
import { formulaRejection, type HastNode } from "./mathCheck.ts";
import rehypeCheckedKatex, { withCheck } from "./rehypeMath.ts";

type Tree = Parameters<ReturnType<typeof rehypeKatex>>[0];
type File = Parameters<ReturnType<typeof rehypeKatex>>[1];

const FILE = { message: () => undefined } as unknown as File;

function text(value: string): HastNode {
  return { type: "text", value };
}

function el(
  tagName: string,
  properties: Record<string, unknown>,
  ...children: HastNode[]
): HastNode {
  return { type: "element", tagName, properties, children };
}

/** The node the parser leaves for a formula: `code.language-math`, inside a
 * `pre` for display math. */
function formulaNode(tex: string, display: boolean): HastNode {
  const code = el(
    "code",
    {
      className: display ? ["language-math"] : ["language-math", "math-inline"],
    },
    text(tex),
  );
  return display ? el("pre", {}, code) : code;
}

/** A paragraph holding the formulas, as the tree `rehype-katex` walks. */
function document(...formulas: HastNode[]): HastNode {
  return {
    type: "root",
    children: [
      el(
        "p",
        {},
        ...formulas.flatMap((f, i) => (i === 0 ? [f] : [text(" "), f])),
      ),
    ],
  };
}

/** KaTeX's own output for a formula, unchecked: the nodes that replace it. */
function unchecked(tex: string, display: boolean): HastNode[] {
  const holder = el("div", {}, formulaNode(tex, display));
  rehypeKatex(KATEX_OPTIONS)(
    { type: "root", children: [holder] } as unknown as Tree,
    FILE,
  );
  return holder.children ?? [];
}

/** Run the checked plugin on a document and return it. */
function run(tree: HastNode): HastNode {
  rehypeCheckedKatex(KATEX_OPTIONS)(tree as unknown as Tree, FILE);
  return tree;
}

function find(node: HastNode, match: (n: HastNode) => boolean): HastNode[] {
  return [
    ...(match(node) ? [node] : []),
    ...(node.children ?? []).flatMap((c) => find(c, match)),
  ];
}

function hasClass(node: HastNode, name: string): boolean {
  const value = node.properties?.className;
  return Array.isArray(value) && value.includes(name);
}

function textOf(node: HastNode): string {
  return node.type === "text"
    ? (node.value ?? "")
    : (node.children ?? []).map(textOf).join("");
}

const CORPUS: string[] = [
  // Fractions, roots, scripts
  String.raw`\frac{a}{b}`,
  String.raw`\dfrac{1}{2} + \tfrac{3}{4}`,
  String.raw`\cfrac{1}{1+\cfrac{1}{x}}`,
  String.raw`\sqrt{x}`,
  String.raw`\sqrt[3]{x^2+1}`,
  String.raw`\sqrt{\frac{a}{b}}`,
  String.raw`x^2`,
  String.raw`x_i`,
  String.raw`x_i^2`,
  String.raw`e^{-x^2/2}`,
  String.raw`a_{n_k}^{m^p}`,
  String.raw`{}^{14}_{6}C`,
  String.raw`\binom{n}{k}`,
  String.raw`\dbinom{n}{k} + \tbinom{n}{k}`,
  String.raw`\genfrac{(}{)}{0pt}{}{a}{b}`,
  String.raw`\over`,
  String.raw`{a \over b}`,
  String.raw`{n \choose k}`,
  // Big operators, limits, integrals
  String.raw`\sum_{i=1}^{n} i^2`,
  String.raw`\prod_{k=0}^{\infty} (1+x^k)`,
  String.raw`\lim_{x \to 0} \frac{\sin x}{x}`,
  String.raw`\int_0^1 x\,dx`,
  String.raw`\iint_D f\,dA`,
  String.raw`\iiint_V f\,dV`,
  String.raw`\oint_C \vec{F}\cdot d\vec{r}`,
  String.raw`\bigcup_{i} A_i \cap \bigcap_j B_j`,
  String.raw`\bigoplus_{i=1}^n V_i`,
  String.raw`\max_{x \in S} f(x)`,
  String.raw`\operatorname{argmin}_{x} f(x)`,
  String.raw`\operatorname*{lim\,sup}_{n} a_n`,
  String.raw`\mathop{\mathrm{Tr}}\limits_{A}`,
  String.raw`\sum\nolimits_{i} x_i`,
  String.raw`\smallint_a^b`,
  // Matrices and environments
  String.raw`\begin{pmatrix} a & b \\ c & d \end{pmatrix}`,
  String.raw`\begin{bmatrix} 1 & 0 \\ 0 & 1 \end{bmatrix}`,
  String.raw`\begin{vmatrix} a & b \\ c & d \end{vmatrix}`,
  String.raw`\begin{Vmatrix} a & b \\ c & d \end{Vmatrix}`,
  String.raw`\begin{Bmatrix} a & b \\ c & d \end{Bmatrix}`,
  String.raw`\begin{matrix} a & b \\ c & d \end{matrix}`,
  String.raw`\begin{smallmatrix} a & b \\ c & d \end{smallmatrix}`,
  String.raw`f(x) = \begin{cases} 1 & x > 0 \\ 0 & \text{otherwise} \end{cases}`,
  String.raw`\begin{rcases} a \\ b \end{rcases} \Rightarrow c`,
  String.raw`\begin{aligned} a &= b + c \\ d &= e \end{aligned}`,
  String.raw`\begin{gathered} a = b \\ c = d \end{gathered}`,
  String.raw`\begin{alignedat}{2} a &= b & c &= d \\ e &= f & g &= h \end{alignedat}`,
  String.raw`\begin{array}{c|cc} a & b & c \\ \hline d & e & f \end{array}`,
  String.raw`\begin{array}{|l|r|} \hline a & b \\ \hline c & d \\ \hline \end{array}`,
  String.raw`\begin{array}{c:c} a & b \\ \hdashline c & d \end{array}`,
  String.raw`\begin{pmatrix} a & b \\[1em] c & d \end{pmatrix}`,
  String.raw`\substack{i < n \\ j < m}`,
  String.raw`\sum_{\substack{0<i<n \\ 0<j<m}} a_{ij}`,
  // Delimiters
  String.raw`\left( \frac{a}{b} \right)`,
  String.raw`\left[ \sum_{i} x_i \right]`,
  String.raw`\left\{ \frac{\frac{a}{b}}{c} \right\}`,
  String.raw`\left| x \right| + \left\| v \right\|`,
  String.raw`\left\langle u, v \right\rangle`,
  String.raw`\left. \frac{df}{dx} \right|_{x=0}`,
  String.raw`\left\lfloor x \right\rfloor \left\lceil y \right\rceil`,
  String.raw`\left( \begin{array}{c} a \\ b \\ c \\ d \end{array} \right)`,
  String.raw`\left( \frac{\frac{\frac{a}{b}}{c}}{d} \right)`,
  String.raw`\left\{ \begin{matrix} 1 \\ 2 \\ 3 \\ 4 \\ 5 \end{matrix} \right\}`,
  String.raw`\big( \Big( \bigg( \Bigg(`,
  String.raw`\bigl[ \Bigl[ \biggl[ \Biggl[ \Biggr] \biggr] \Bigr] \bigr]`,
  String.raw`\left( a \middle| b \right)`,
  String.raw`\left\uparrow \frac{a}{b} \right\downarrow`,
  String.raw`\left\lvert x \right\rvert`,
  // Over and under
  String.raw`\overbrace{a+b+c}^{3}`,
  String.raw`\underbrace{a+b+c}_{3}`,
  String.raw`\overbrace{a+\cdots+z}^{\text{letters}}_{x}`,
  String.raw`\overline{AB} + \underline{CD}`,
  String.raw`\overline{\overline{x}}`,
  String.raw`\vec{v} + \vec{AB}`,
  String.raw`\hat{x} + \widehat{xyz} + \widehat{abcdefgh}`,
  String.raw`\tilde{x} + \widetilde{xyz} + \widetilde{abcdefgh}`,
  String.raw`\bar{x} + \dot{x} + \ddot{x} + \dddot{x} + \ddddot{x}`,
  String.raw`\check{x} + \breve{x} + \acute{x} + \grave{x} + \mathring{x}`,
  String.raw`\overrightarrow{AB} + \overleftarrow{AB}`,
  String.raw`\overleftrightarrow{AB} + \underleftrightarrow{AB}`,
  String.raw`\underrightarrow{AB} + \underleftarrow{AB}`,
  String.raw`\overgroup{AB} + \undergroup{AB} + \overlinesegment{AB}`,
  String.raw`\widecheck{abc}`,
  String.raw`\utilde{abc}`,
  String.raw`\xrightarrow{abc} \xleftarrow{def}`,
  String.raw`\xrightarrow[below]{above}`,
  String.raw`\xleftrightarrow{x} \xRightarrow{y} \xLeftarrow{z}`,
  String.raw`\xhookrightarrow{a} \xtwoheadrightarrow{b} \xmapsto{c}`,
  String.raw`\xlongequal{abc} \xrightleftharpoons{x} \xtofrom{y}`,
  String.raw`\underset{a}{b} + \overset{c}{d}`,
  String.raw`\stackrel{!}{=} \overset{\text{def}}{=}`,
  String.raw`\mathrel{\mathop{=}\limits^{\text{def}}}`,
  // Fonts and text
  String.raw`\text{plain text here}`,
  String.raw`\text{if } x > 0 \text{ and } \textit{italic} \textbf{bold}`,
  String.raw`\textrm{roman} \textsf{sans} \texttt{mono} \textup{up} \textnormal{n}`,
  String.raw`\mathbb{R} \mathbb{N} \mathbb{Z}`,
  String.raw`\mathcal{L} \mathcal{F} \mathscr{A}`,
  String.raw`\mathfrak{g} \mathfrak{sl}_2`,
  String.raw`\mathsf{A} \mathtt{B} \mathrm{C} \mathit{D} \mathbf{E} \mathnormal{F}`,
  String.raw`\boldsymbol{\alpha} \bm{x} \pmb{\Omega}`,
  String.raw`\mathbf{x} \cdot \mathbf{y}`,
  String.raw`\Bbb{Q} \bf{b} \rm{r} \it{i} \cal{C} \frak{f}`,
  String.raw`\verb|a_b c|`,
  String.raw`\operatorname{sinh}\, x`,
  String.raw`\operatorname{rank}(A)`,
  String.raw`\sin \cos \tan \log \ln \exp \det \gcd \min \max`,
  // Colour, boxes, marks
  String.raw`\color{red} x + \color{#00ff00} y`,
  String.raw`\textcolor{blue}{x} + \textcolor{#abc}{y}`,
  String.raw`\colorbox{yellow}{abc}`,
  String.raw`\colorbox{#ffee00}{$x^2$}`,
  String.raw`\fcolorbox{red}{yellow}{abc}`,
  String.raw`\boxed{x = y}`,
  String.raw`\fbox{abc}`,
  String.raw`\cancel{x} + \bcancel{y} + \xcancel{z}`,
  String.raw`\sout{struck}`,
  String.raw`\phase{45}`,
  String.raw`\angl{x}`,
  String.raw`\phantom{abc} + \hphantom{abc} + \vphantom{abc}`,
  String.raw`\smash{\frac{a}{b}} + \smash[t]{x} + \smash[b]{y}`,
  String.raw`\mathllap{x} \mathrlap{y} \mathclap{z}`,
  String.raw`\llap{x} \rlap{y} \clap{z}`,
  String.raw`\rule{1em}{2pt} \rule[1ex]{3em}{1pt}`,
  String.raw`\kern 1em a \kern -0.5em b \mkern 3mu c \mskip 2mu d`,
  String.raw`\raisebox{0.5em}{x} \raisebox{-1ex}{y}`,
  String.raw`\hspace{2em} a \hskip 1em b \hspace*{1em} c`,
  String.raw`\vcenter{\hbox{x}}`,
  String.raw`\hbox{abc}`,
  // Tags and equation numbers
  // Sizing and style
  String.raw`\tiny a \scriptsize b \footnotesize c \small d \normalsize e`,
  String.raw`\large f \Large g \LARGE h \huge i \Huge j`,
  String.raw`\displaystyle \sum_i x_i`,
  String.raw`\textstyle \sum_i x_i`,
  String.raw`\scriptstyle x \scriptscriptstyle y`,
  String.raw`\mathchoice{a}{b}{c}{d}`,
  String.raw`\char"41`,
  String.raw`\html@mathml{a}{b}`,
  // Spacing
  String.raw`a\,b\:c\;d\ e\quad f\qquad g\!h`,
  String.raw`a\thinspace b\medspace c\thickspace d\negthinspace e\negmedspace f\negthickspace g`,
  String.raw`a\enspace b\nobreakspace c`,
  String.raw`\mathbin{\#} \mathrel{R} \mathord{o} \mathopen{[} \mathclose{]} \mathpunct{,} \mathinner{i}`,
  String.raw`a \\ b`,
  String.raw`a \newline b`,
  String.raw`\\[2em]`,
  String.raw`\nobreak a \allowbreak b`,
  // Symbols
  String.raw`\alpha \beta \gamma \delta \epsilon \varepsilon \zeta \eta \theta \vartheta`,
  String.raw`\iota \kappa \lambda \mu \nu \xi \pi \varpi \rho \varrho \sigma \varsigma`,
  String.raw`\tau \upsilon \phi \varphi \chi \psi \omega`,
  String.raw`\Gamma \Delta \Theta \Lambda \Xi \Pi \Sigma \Upsilon \Phi \Psi \Omega`,
  String.raw`\varGamma \varDelta \varOmega`,
  String.raw`\leftarrow \rightarrow \leftrightarrow \Leftarrow \Rightarrow \Leftrightarrow`,
  String.raw`\longleftarrow \longrightarrow \Longrightarrow \Longleftrightarrow \longmapsto`,
  String.raw`\uparrow \downarrow \updownarrow \nearrow \searrow \swarrow \nwarrow`,
  String.raw`\hookrightarrow \hookleftarrow \rightsquigarrow \twoheadrightarrow \mapsto`,
  String.raw`\rightleftharpoons \leftharpoonup \rightharpoondown \circlearrowleft`,
  String.raw`\leq \geq \neq \approx \equiv \sim \simeq \cong \propto \ll \gg`,
  String.raw`\in \notin \ni \subset \supset \subseteq \supseteq \cup \cap \emptyset \varnothing`,
  String.raw`\not= \not\in \not\subset \not\equiv \not<`,
  String.raw`\neg \land \lor \lnot \forall \exists \nexists \top \bot \vdash \models`,
  String.raw`\pm \mp \times \div \cdot \ast \star \circ \bullet \oplus \otimes \odot`,
  String.raw`\infty \partial \nabla \hbar \ell \Re \Im \aleph \wp \angle \triangle \square`,
  String.raw`\ldots \cdots \vdots \ddots \dots \dotsc \dotsb`,
  String.raw`\because \therefore \checkmark \dagger \ddagger \S \P \copyright`,
  String.raw`\lbrace \rbrace \lbrack \rbrack \lvert \rvert \lVert \rVert`,
  String.raw`\Box \Diamond \blacksquare \bigstar \clubsuit \heartsuit`,
  String.raw`\imath \jmath \Finv \Game \eth \beth \gimel \daleth`,
  String.raw`\Bbbk \mho \diagup \diagdown \measuredangle`,
  String.raw`\text{caf\'e na\"ive \AA \ss \o}`,
  String.raw`é ü ñ 中文 α ∑ ∫`,
  // Modular and misc.
  String.raw`a \pmod{n} \quad a \bmod n \quad a \pod{n} \quad a \mod n`,
  String.raw`\ \mathstrut`,
  String.raw`\mathrm{d}x`,
  String.raw`\Pr(A \mid B) \implies \iff \impliedby`,
  String.raw`\def\foo#1{#1^2} \foo{x}`,
  String.raw`\gdef\a{b} \a`,
  String.raw`\let\b\alpha \b`,
  String.raw`\mathop{\mathrm{rot}} \mathop{\rm div}`,
  String.raw`\begin{array}{ccc} 1 & 2 & 3 \\ \hline 4 & 5 & 6 \end{array}`,
  String.raw`\begin{array}{c} a \\[3pt] b \end{array}`,
  String.raw`\mathbf{\Gamma}`,
  String.raw`\text{\textbf{b} \textit{i} \emph{e}}`,
  String.raw`\TeX \LaTeX \KaTeX`,
  String.raw`\underline{\underline{x}}`,
  String.raw`\sqrt{\sqrt{\sqrt{\frac{\frac{a}{b}}{c}}}}`,
  String.raw`\sqrt[n]{\left(\frac{a}{b}\right)^{2}}`,
  String.raw`\left\{ \sqrt{\frac{\sum_{i}^{n} x_i^2}{\prod_j y_j}} \right\}`,
  String.raw`\#`,
  String.raw`\mathbb{1}`,
  String.raw`x\ \text{and}\ y`,
  String.raw`a\mathrel{\rlap{/}{=}}b`,
  String.raw`\vcenter to 1em{\hbox{x}}`,
  String.raw`\Large \frac{1}{2}`,
  String.raw`\thinspace`,
  String.raw`\pmb{\mu}`,
  String.raw`\rm x`,
  String.raw`\overbrace{\underbrace{x}_{a}}^{b}`,
];

/** Environments and commands KaTeX allows in display mode only. */
const DISPLAY_ONLY: string[] = [
  String.raw`\begin{align*} a &= b \\ c &= d \end{align*}`,
  String.raw`\begin{split} a &= b \\ &= c \end{split}`,
  String.raw`\begin{CD} A @>f>> B \\ @VVV @AAA \\ C @= D \end{CD}`,
  String.raw`x = y \tag{1}`,
  String.raw`x = y \tag*{(A)}`,
  String.raw`\begin{align} a &= b \tag{2} \\ c &= d \notag \end{align}`,
  String.raw`\begin{equation} a = b \end{equation}`,
  String.raw`\begin{align} a &= b \\ c &= d \end{align}`,
];

describe("the corpus", () => {
  test("is broad enough to say something", () => {
    expect(CORPUS.length + DISPLAY_ONLY.length).toBeGreaterThanOrEqual(80);
  });

  const cases: [string, boolean][] = [
    ...CORPUS.flatMap((tex): [string, boolean][] => [
      [tex, false],
      [tex, true],
    ]),
    ...DISPLAY_ONLY.map((tex): [string, boolean] => [tex, true]),
  ];
  for (const [tex, display] of cases) {
    test(`${display ? "display" : "inline"}: ${tex}`, () => {
      const produced = unchecked(tex, display);
      const json = JSON.stringify(produced);
      // A formula KaTeX cannot parse comes out as its error span, and one
      // with a command it does not define comes out in the error colour. The
      // corpus holds formulas that do neither, so what it checks is KaTeX's
      // output for TeX it understands.
      expect(json, `KaTeX could not render ${tex}`).not.toContain(
        "katex-error",
      );
      expect(json, `KaTeX marked part of ${tex} as an error`).not.toContain(
        "var(--warn)",
      );
      expect(formulaRejection(produced)).toBeNull();

      const tree = run(document(formulaNode(tex, display)));
      expect(find(tree, (n) => hasClass(n, "katex"))).toHaveLength(1);
      expect(find(tree, (n) => hasClass(n, "language-math"))).toEqual([]);
    });
  }
});

describe("commands that need trust", () => {
  // With `trust` off KaTeX does not build the node for any of these: it
  // renders the command's name in the error colour and none of its
  // arguments. The allowlist is not what stops them; it would also reject the
  // nodes they make with trust on (the `a` and `mglyph`/`img` cases below, and
  // `id`, `data-*` and a free `class` on any span).
  const COMMANDS: string[] = [
    String.raw`\href{https://example.com}{x}`,
    String.raw`\href{javascript:alert(1)}{x}`,
    String.raw`\url{https://example.com}`,
    String.raw`\htmlClass{evilclass}{x}`,
    String.raw`\htmlData{evil=b}{x}`,
    String.raw`\htmlId{evilid}{x}`,
    String.raw`\htmlStyle{position:fixed}{x}`,
    String.raw`\includegraphics{evil.png}`,
    String.raw`\includegraphics[height=1em]{https://example.com/evil.png}`,
  ];

  for (const tex of COMMANDS) {
    test(`${tex} renders as its name in the error colour`, () => {
      const produced = unchecked(tex, false);
      const root = { type: "root", children: produced };
      expect(find(root, (n) => n.tagName === "a")).toEqual([]);
      expect(find(root, (n) => n.tagName === "img")).toEqual([]);
      expect(find(root, (n) => n.tagName === "mglyph")).toEqual([]);
      // The command's arguments are in the annotation's TeX and, for `\url`,
      // in the text; no element gets an attribute or class from them.
      for (const element of find(root, (n) => n.type === "element")) {
        for (const [property, value] of Object.entries(
          element.properties ?? {},
        )) {
          expect(property).not.toMatch(/^(href|src|id|data.*|on.*)$/i);
          if (property === "className")
            expect(value).not.toContain("evilclass");
        }
      }
      expect(JSON.stringify(root)).toContain("var(--warn)");
      // The error colour is allowed output, so the formula is still typeset.
      const tree = run(document(formulaNode(tex, false)));
      expect(find(tree, (n) => hasClass(n, "katex"))).toHaveLength(1);
      expect(find(tree, (n) => n.tagName === "a")).toEqual([]);
    });
  }

  test("the check rejects the nodes trust would make", () => {
    const withTrust = (child: HastNode) =>
      el("span", { className: ["katex"] }, child);
    for (const child of [
      el("a", { href: "https://example.com" }, text("x")),
      el("img", { src: "https://example.com/x.png" }),
      el("mglyph", { src: "https://example.com/x.png" }),
      el("span", { id: "x" }),
      el("span", { dataEvil: "b" }),
    ]) {
      expect(formulaRejection([withTrust(child)])).not.toBeNull();
    }
  });
});

describe("a formula KaTeX cannot parse", () => {
  test("keeps KaTeX's error span, which the lists cover", () => {
    const tree = run(document(formulaNode(String.raw`\frac{1`, false)));
    const errors = find(tree, (n) => hasClass(n, "katex-error"));
    expect(errors).toHaveLength(1);
    expect(textOf(errors[0])).toBe(String.raw`\frac{1`);
    expect(find(tree, (n) => hasClass(n, "language-math"))).toEqual([]);
  });
});

describe("the check fails closed", () => {
  // Each subtree is what KaTeX would not make. The plugin gets it through a
  // KaTeX stand-in: `rehype-katex` replaced by a function that returns the
  // subtree, so the formula's own node is what remains when the check says no.
  const hostile: [string, HastNode][] = [
    [
      "an a with an href",
      el("span", { className: ["katex"] }, el("a", { href: "https://x.test" })),
    ],
    [
      "a script",
      el("span", { className: ["katex"] }, el("script", {}, text("1"))),
    ],
    [
      "an img with a src",
      el(
        "span",
        { className: ["katex"] },
        el("img", { src: "https://x.test/p" }),
      ),
    ],
    ["an iframe", el("span", { className: ["katex"] }, el("iframe", {}))],
    [
      "a span with onclick",
      el("span", { className: ["katex"] }, el("span", { onClick: "alert(1)" })),
    ],
    [
      "a span with an id",
      el("span", { className: ["katex"] }, el("span", { id: "x" })),
    ],
    [
      "a span with a data attribute",
      el("span", { className: ["katex"] }, el("span", { dataX: "1" })),
    ],
    [
      "a span with an unknown class shape",
      el("span", { className: ["katex", "a b;c"] }),
    ],
    [
      "a position: fixed style",
      el("span", { className: ["katex"], style: "position:fixed;top:0em" }),
    ],
    [
      "a position: absolute style",
      el("span", { className: ["katex"], style: "position:absolute" }),
    ],
    [
      "a background: url style",
      el("span", {
        className: ["katex"],
        style: "background:url(https://x.test/p)",
      }),
    ],
    [
      "a url in an allowed property",
      el("span", {
        className: ["katex"],
        style: "background-color:url(https://x.test/p)",
      }),
    ],
    [
      "an unknown style property",
      el("span", { className: ["katex"], style: "float:left" }),
    ],
    [
      "a z-index style",
      el("span", { className: ["katex"], style: "z-index:9999" }),
    ],
    [
      "an expression in a style",
      el("span", { className: ["katex"], style: "width:expression(alert(1))" }),
    ],
    [
      "an unknown MathML attribute",
      el(
        "span",
        { className: ["katex"] },
        el("math", {}, el("mi", { href: "x" })),
      ),
    ],
    [
      "a MathML attribute KaTeX does not set",
      el(
        "span",
        { className: ["katex"] },
        el("math", {}, el("mi", { actiontype: "x" })),
      ),
    ],
    [
      "a foreignObject inside an svg",
      el(
        "span",
        { className: ["katex"] },
        el("svg", { width: "1em" }, el("foreignObject", {}, el("span", {}))),
      ),
    ],
    [
      "an xlink:href on a path",
      el(
        "span",
        { className: ["katex"] },
        el("svg", {}, el("path", { xLinkHref: "x" })),
      ),
    ],
    [
      "a comment node",
      el("span", { className: ["katex"] }, { type: "comment", value: "x" }),
    ],
    [
      "a raw node",
      el("span", { className: ["katex"] }, { type: "raw", value: "<b>" }),
    ],
    [
      "a title on a span that is not an error span",
      el("span", { className: ["katex"], title: "x" }),
    ],
  ];

  for (const [name, subtree] of hostile) {
    test(`${name} is rejected`, () => {
      expect(formulaRejection([subtree])).not.toBeNull();
    });
  }

  for (const [name, subtree] of hostile) {
    test(`${name}: the formula shows its source and none of the subtree`, () => {
      // A KaTeX stand-in that makes the hostile subtree for every formula.
      const hostileKatex = ((tree: HastNode) => {
        const holder = (tree.children ?? [])[0];
        holder.children = [subtree];
      }) as unknown as ReturnType<typeof rehypeKatex>;
      const tree = document(
        formulaNode("x+y", false),
        formulaNode("z^2", true),
      );
      withCheck(hostileKatex)(tree as unknown as Tree, FILE);
      // The parser's nodes remain, with their text, and nothing else.
      const names = find(tree, (n) => n.type === "element").map(
        (n) => n.tagName,
      );
      expect(names).toEqual(["p", "code", "pre", "code"]);
      expect(textOf(tree)).toBe("x+y z^2");
    });
  }

  test("one rejected formula does not take a passing one with it", () => {
    const tree = run(
      document(
        formulaNode("a+b", false),
        formulaNode(String.raw`\sqrt{c}`, true),
        formulaNode("d", false),
      ),
    );
    expect(find(tree, (n) => hasClass(n, "katex"))).toHaveLength(3);
  });
});
