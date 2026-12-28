import React from "react";
import { createRoot } from "react-dom/client";
import Game from "./Game";

const root = document.getElementById("app");
if (root) createRoot(root).render(React.createElement(Game));
