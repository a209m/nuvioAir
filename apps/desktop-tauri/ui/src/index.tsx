import "./styles/tokens.css";
import "./styles/themes.css";
import "./styles/typography.css";
import "./styles/focus.css";
import { render } from "solid-js/web";
import { App } from "./App";

const root = document.getElementById("root");
if (!root) {
  throw new Error("Missing #root mount element");
}

render(() => <App />, root);
