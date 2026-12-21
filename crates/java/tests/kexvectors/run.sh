#!/bin/sh
# Regenerate vectors.txt from Mojang's own classes. Usage:
#   run.sh <server-dir>
# where <server-dir> is the working directory of an unpacked vanilla 26.4.1 server: it holds
# versions/26.4.1/server-26.4.1.jar and libraries/ (both appear after the bundler jar has run
# once, e.g. `java -jar server.jar --initSettings`, or in the /data volume of the
# itzg/minecraft-server image). Needs docker; the classes need Java 25 and the harness is run
# from source, so it uses a JDK image.
set -eu
server_dir=$(cd "$1" && pwd)
here=$(cd "$(dirname "$0")" && pwd)
docker run --rm --entrypoint sh \
  -v "$server_dir:/mc:ro" -v "$here:/harness:ro" eclipse-temurin:25-jdk -c '
    cp=$(ls /mc/versions/*/server-*.jar | head -1)
    for jar in $(find /mc/libraries -name "*.jar"); do cp="$cp:$jar"; done
    exec java -cp "$cp" /harness/KexVectors.java' > "$here/vectors.txt.new"
mv "$here/vectors.txt.new" "$here/vectors.txt"
echo "wrote $here/vectors.txt"
