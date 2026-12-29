#!/bin/sh
DIR="$(cd "$(dirname "$0")" && pwd)"
export PATH="$DIR:$PATH"
export DYLD_LIBRARY_PATH="$DIR/lib64:$DYLD_LIBRARY_PATH"
if [ ! -f "$DIR/arut.jar" ]; then
    echo "[ERROR] arut.jar not found."
    exit 1
fi
if [ -n "$JAVA_HOME" ] && [ -x "$JAVA_HOME/bin/java" ]; then
    JAVA_CMD="$JAVA_HOME/bin/java"
elif command -v java >/dev/null 2>&1; then
    JAVA_CMD="java"
else
    echo "[ERROR] Java 17 or newer was not found. Install a JDK or set JAVA_HOME, or use the Rust edition instead."
    exit 1
fi
exec "$JAVA_CMD" -jar "$DIR/arut.jar" "$@"
