import type { ReactNode, SVGProps } from "react";

function AgentGlyph({
  children,
  ...props
}: SVGProps<SVGSVGElement> & { children: ReactNode }) {
  return (
    <svg
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.5"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      {...props}
    >
      {children}
    </svg>
  );
}

export function AgentClaude(props: SVGProps<SVGSVGElement>) {
  return (
    <AgentGlyph {...props}>
      <path d="M8 1.75V14.25M1.75 8H14.25M3.6 3.6L12.4 12.4M12.4 3.6L3.6 12.4" />
    </AgentGlyph>
  );
}

export function AgentCodex(props: SVGProps<SVGSVGElement>) {
  return (
    <AgentGlyph {...props}>
      <path d="M8 1.5L13.6 4.75V11.25L8 14.5L2.4 11.25V4.75Z" />
      <path d="M5.25 6.25L7 8L5.25 9.75M8.5 10H10.75" />
    </AgentGlyph>
  );
}

export function AgentAntigravity(props: SVGProps<SVGSVGElement>) {
  return (
    <AgentGlyph {...props}>
      <path d="M2 13.5C5 13.5 5 2.5 8 2.5S11 13.5 14 13.5" />
      <path d="M8 13.5V8M6.25 9.75L8 8L9.75 9.75" />
    </AgentGlyph>
  );
}

export function AgentFugu(props: SVGProps<SVGSVGElement>) {
  return (
    <AgentGlyph {...props}>
      <circle cx="6.75" cy="8.25" r="4.25" />
      <path d="M11 8.25L14.25 5.75V10.75Z" />
      <path d="M6.75 4V2M3.75 5.25L2.5 4M9.75 5.25L11 4M6.75 12.5V14.5M3.75 11.25L2.5 12.5M9.75 11.25L11 12.5" />
      <circle cx="5.25" cy="7.5" r="0.75" fill="currentColor" stroke="none" />
    </AgentGlyph>
  );
}
