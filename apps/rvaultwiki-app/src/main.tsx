import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import "./styles.css";

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>,
);

// iOS can scroll the web view itself (not just inner panes) to bring a focused
// field above the keyboard, or leave it scrolled after the keyboard closes. That
// shifts the whole app, toolbar and tab strip included. The shell is never meant
// to scroll, so put it back whenever the window or visual viewport moves.
const resetShellScroll = () => {
  if (window.scrollX !== 0 || window.scrollY !== 0) window.scrollTo(0, 0);
  if (document.documentElement.scrollTop !== 0) document.documentElement.scrollTop = 0;
  if (document.body.scrollTop !== 0) document.body.scrollTop = 0;
};
window.addEventListener("scroll", resetShellScroll, { passive: true });
window.visualViewport?.addEventListener("scroll", resetShellScroll);
window.visualViewport?.addEventListener("resize", resetShellScroll);
