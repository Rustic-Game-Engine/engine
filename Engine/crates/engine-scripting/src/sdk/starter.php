<?php
require __DIR__ . "/rustic.php";

function on_start(): void {
    global $rustic;
    $rustic->log("info", "Behavior started");
}
rustic_run(["on_start" => "on_start"]);
