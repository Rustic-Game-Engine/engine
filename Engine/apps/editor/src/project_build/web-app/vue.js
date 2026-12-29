import { createApp, h } from "vue";

createApp({
  render: () => h("iframe", {
    title: "Game", src: "./game/index.html", allow: "fullscreen; gamepad"
  })
}).mount("#app");
