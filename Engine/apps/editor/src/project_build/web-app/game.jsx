import React from "react";

export default function Game() {
  return <iframe title="Game" src="./game/index.html" allow="fullscreen; gamepad"
    style={{ position: "fixed", inset: 0, width: "100%", height: "100%", border: 0 }} />;
}
