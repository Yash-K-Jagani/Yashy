<?php
require __DIR__ . '/yashy_bridge.php';

$functions = YashyBridge::load($argv[1]);
echo $functions->twice(21), "\n";
echo $functions->isEven(4) ? "true\n" : "false\n";
echo $functions->negate(false) ? "true\n" : "false\n";
echo $functions->greeting(), "\n";
echo $functions->shout("hey"), "\n";
