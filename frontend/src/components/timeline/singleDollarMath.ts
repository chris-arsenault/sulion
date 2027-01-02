import type { Element, Root } from "hast";
import type {} from "micromark-extension-math";
import type { Code, State, Tokenizer } from "micromark-util-types";
import rehypeKatex from "rehype-katex";
import type {} from "remark-parse";
import type { Plugin } from "unified";

const DOLLAR = 36;
const BACKSLASH = 92;
const BACKTICK = 96;

// Let Markdown decide where inline syntax is legal. Emit remark-math's
// tokens so TeX escapes and subscripts survive Markdown parsing.
export const remarkSingleDollarMath: Plugin = function () {
  const data = this.data();
  (data.micromarkExtensions ??= []).push({
    text: { [DOLLAR]: { tokenize: tokenizeSingleDollar, previous: (code) => code !== DOLLAR } },
  });
};

function whitespace(code: Code): boolean {
  return code === null || code < 0 || /\s/u.test(String.fromCharCode(code));
}

const tokenizeSingleDollar: Tokenizer = function (effects, ok, nok) {
  let escaped = false;
  let trailingSpace = false;

  return (code) => {
    effects.enter("mathText");
    effects.enter("mathTextSequence");
    effects.consume(code);
    effects.exit("mathTextSequence");
    return first;
  };

  function first(code: Code) {
    if (code === DOLLAR || whitespace(code)) return nok(code);
    effects.enter("mathTextData");
    return body(code);
  }

  function body(code: Code): ReturnType<State> {
    // Negative micromark codes represent line endings and tabs.
    if (code === null || code < 0 || code === BACKTICK) return nok(code);
    if (code === DOLLAR && !escaped) {
      if (trailingSpace) return nok(code);
      effects.exit("mathTextData");
      effects.enter("mathTextSequence");
      effects.consume(code);
      effects.exit("mathTextSequence");
      effects.exit("mathText");
      return after;
    }
    escaped = code === BACKSLASH && !escaped;
    trailingSpace = whitespace(code);
    effects.consume(code);
    return body;
  }

  function after(code: Code) {
    // A second price or shell variable can look like a closing delimiter.
    if (code !== null && /[\p{L}\p{N}_$]/u.test(String.fromCharCode(code))) return nok(code);
    return ok(code);
  }
};

// rehype-katex reports parse failures even when its retry produces a
// normal-looking KaTeX span (for example, for an unknown command).
// Remember the source positions before it replaces the nodes in place.
export const rehypeTimelineMath: Plugin<[], Root> = function () {
  const render = rehypeKatex({ strict: "ignore", errorColor: "var(--warn-fg)" });
  return (tree, file) => {
    const source = String(file);
    const candidates = new Map<number, { parent: Element | Root; index: number }>();

    function collect(parent: Element | Root) {
      parent.children.forEach((node, index) => {
        if (node.type !== "element") return;
        const start = node.position?.start.offset;
        if (node.tagName !== "code") {
          collect(node);
        } else if (start != null && source[start] === "$" && source[start + 1] !== "$") {
          candidates.set(start, { parent, index });
        }
      });
    }

    if (source.includes("$")) collect(tree);
    render(tree, file);
    for (const { source: plugin, place } of file.messages) {
      if (plugin !== "rehype-katex" || !place || !("start" in place)) continue;
      const start = place.start.offset;
      if (start == null) continue;
      const match = candidates.get(start);
      if (match) {
        match.parent.children[match.index] = { type: "text", value: source.slice(start, place.end.offset) };
      }
    }
  };
};
