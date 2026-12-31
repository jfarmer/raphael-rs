#!/bin/sh
# Waits for the counting run with process id $1, then counts the instructions of each phase and builds step tables.
while kill -0 "$1" 2>/dev/null; do sleep 5; done
python3 run.py phases
