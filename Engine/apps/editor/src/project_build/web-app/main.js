const game = document.createElement("iframe");
game.title = "Game";
game.src = "./game/index.html";
game.allow = "fullscreen; gamepad";
document.querySelector("#app")?.append(game);
