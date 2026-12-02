#!/usr/bin/env bash
# smoke.sh's screenshot taker (`GITVOLT_SHOT_CMD`, bench.rs): the whole screen, at a script's `shot` line.
#   smoke-shot.sh <pid> <out.png>
case "$(uname -s)" in
  Darwin) exec screencapture -x "$2" ;;
  *) exec import -window root "$2" ;;
esac
