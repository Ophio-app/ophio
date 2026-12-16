// SPDX-License-Identifier: Apache-2.0
//
// Safe Markdown rendering: no raw HTML, no remote images fetched implicitly,
// links open outside the app only when tapped.

import { Component, createContext, memo, useContext, useMemo, type CSSProperties, type ReactNode } from "react";
import ReactMarkdown, { defaultUrlTransform, type Components } from "react-markdown";
import remarkGfm from "remark-gfm";
import { splitFrontMatter } from "./frontMatter";
import { MAX_MARKDOWN_NESTING, markdownNesting } from "./markdownNesting";
import { remarkWindowsFileLinks } from "./windowsFileLinks";

const LinkTo = createContext<{
  open: (href: string) => void;
  allows?: (href: string) => boolean;
} | null>(null);

function Link({ href, children }: { href?: string; children?: ReactNode }) {
  const links = useContext(LinkTo);
  if (!href || !links || (links.allows && !links.allows(href))) return <span>{children}</span>;
  return (
    <a
      href={href}
      onClick={(e) => {
        e.preventDefault();
        links.open(href);
      }}
      onAuxClick={(e) => e.preventDefault()}
      rel="noreferrer noopener"
    >
      {children}
    </a>
  );
}

// Made once. A component made on every render is a new kind of element to
// React, so each code block and table would be built again whenever the
// screen around it changed, and snap back to where it started scrolling.
const components: Components = {
  a: ({ href, children }) => <Link href={href}>{children}</Link>,
  ol: ({ node, start = 1, children, ...props }) => {
    // Size each list's own gutter, including lists that start at 100 or grow
    // past it while streaming. Nested lists must not inherit a parent's width.
    const count = node?.children.filter((child) => child.type === "element" && child.tagName === "li").length ?? 0;
    const digits = String(start + Math.max(0, count - 1)).length;
    return (
      <ol {...props} start={start} style={{ "--md-marker-width": `${digits}ch` } as CSSProperties}>
        {children}
      </ol>
    );
  },
  img: ({ alt, src }) => (
    <span className="md__img">
      [{alt || "image"}
      {typeof src === "string" && src ? `: ${src}` : ""}]
    </span>
  ),
  table: ({ children }) => (
    <div className="md__table" tabIndex={0} role="region" aria-label="Table">
      <table>{children}</table>
    </div>
  ),
  pre: ({ children }) => (
    <pre className="md__pre" tabIndex={0}>
      {children}
    </pre>
  ),
  // Text shown on a screen sits under the screen's own title, so its
  // headings start a level down, each looking as written.
  h1: ({ children }) => <h2 className="md__h1">{children}</h2>,
  h2: ({ children }) => <h3 className="md__h2">{children}</h3>,
  h3: ({ children }) => <h4 className="md__h3">{children}</h4>,
  h4: ({ children }) => <h5 className="md__h4">{children}</h5>,
  h5: ({ children }) => <h6 className="md__h5">{children}</h6>,
  h6: ({ children }) => <h6 className="md__h6">{children}</h6>,
};

const urlTransform = (url: string) => {
  // A Windows drive is not a URL protocol. Markdown encodes backslashes as
  // %5C; restore them so the project file handler can recognize the drive.
  if (/^[a-z]:(?:[\\/]|%5c)/i.test(url)) return url.replace(/%5c/gi, "\\");
  // `README.md:12` cites a line in a file, but react-markdown takes
  // `README.md:` for an unknown protocol. Keep a filename with a numeric
  // line suffix; every other address goes through the usual check.
  return /^[^:/?#\\]+\.[^:/?#\\]+:\d+(?:[:-]\d+)?$/.test(url) ? url : defaultUrlTransform(url);
};

/** A host must supply a handler to make links interactive. `document` shows
 * leading YAML front matter as properties, not as ordinary Markdown. */
export function Markdown({
  onLink,
  linkAllowed,
  ...rest
}: {
  text: string;
  onLink?: (href: string) => void;
  linkAllowed?: (href: string) => boolean;
  className?: string;
  document?: boolean;
}) {
  const links = useMemo(() => onLink ? { open: onLink, allows: linkAllowed } : null, [onLink, linkAllowed]);
  return (
    <LinkTo.Provider value={links}>
      <Fallback text={rest.text} className={rest.className}>
        <Rendered {...rest} />
      </Fallback>
    </LinkTo.Provider>
  );
}

const plainStyle: CSSProperties = { margin: 0, font: "inherit", whiteSpace: "pre-wrap" };

/** The text as written, where Markdown can't be shown. */
function Plain({ text, className }: { text: string; className?: string }) {
  return (
    <div className={["md", className].filter(Boolean).join(" ")}>
      <pre style={plainStyle}>{text}</pre>
    </div>
  );
}

// A streamed reply can fail on every piece; a few reports say as much.
let reported = 0;

/** Text that fails to render is shown as written, here and nowhere else, so
 * one reply or file can't take the rest of the app down with it. The next
 * text tries Markdown again, as a streamed reply grows past the bad part. */
class Fallback extends Component<{ text: string; className?: string; children: ReactNode }, { failed: boolean }> {
  state = { failed: false };
  static getDerivedStateFromError() { return { failed: true }; }
  componentDidCatch(error: unknown) {
    // Imported when needed: a static import pulls the registry into the
    // chunk the screens share, the first page load then fetches that chunk,
    // and its styles load before the app-wide ones (css-order-check.mjs).
    if (reported < 3) { reported++; void import("../diagnostics/crashes").then(({ crashes }) => crashes.capture(error, "render")); }
  }
  componentDidUpdate(previous: { text: string }) {
    if (this.state.failed && previous.text !== this.props.text) this.setState({ failed: false });
  }
  render() {
    return this.state.failed ? <Plain text={this.props.text} className={this.props.className} /> : this.props.children;
  }
}

const Rendered = memo(function Rendered({
  text,
  className,
  document = false,
}: {
  text: string;
  className?: string;
  document?: boolean;
}) {
  const { front, body } = document
    ? splitFrontMatter(text)
    : { front: null, body: text };
  // Rendering goes a level deeper for each level of nesting; past the limit
  // the stack could run out.
  if (markdownNesting(body) > MAX_MARKDOWN_NESTING) return <Plain text={text} className={className} />;
  return (
    <div className={["md", className].filter(Boolean).join(" ")}>
      {front && (
        <section className="md__front" aria-label="File details">
          <p className="md__front-label">File details</p>
          {front.fields ? (
            <dl>
              {front.fields.map(([key, value], i) => (
                <div key={i}>
                  <dt>{key}</dt>
                  <dd>{value}</dd>
                </div>
              ))}
            </dl>
          ) : (
            <pre className="md__front-raw" tabIndex={0}>
              {front.raw}
            </pre>
          )}
        </section>
      )}
      <ReactMarkdown
        remarkPlugins={[remarkGfm, remarkWindowsFileLinks]}
        skipHtml
        components={components}
        urlTransform={urlTransform}
      >
        {body}
      </ReactMarkdown>
    </div>
  );
});
