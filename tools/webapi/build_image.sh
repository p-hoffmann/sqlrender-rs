#!/usr/bin/env bash
# Usage: tools/webapi/build_image.sh <WebAPI image> <sqlrender-rs jar> <tag for the new image>
#
# Builds a WebAPI image whose SqlRender jar is replaced by the sqlrender-rs jar.
# - WebAPI 3 (Spring Boot executable WebAPI.jar): the jar is rewritten by swap_sqlrender.py.
# - WebAPI 2 (exploded war, WEB-INF/lib): the SqlRender jar is deleted and ours copied in.
# Either way the build fails if the image has no SqlRender jar, or still has one afterwards.
set -euo pipefail

image=$1
jar=$(realpath "$2")
tag=$3
here=$(cd "$(dirname "$0")" && pwd)
ctx=$(mktemp -d)
trap 'rm -rf "$ctx"' EXIT

cp "$jar" "$ctx/"
jar_name=$(basename "$jar")
workdir=$(docker image inspect "$image" --format '{{.Config.WorkingDir}}')

if docker run --rm --entrypoint sh "$image" -c 'test -f WebAPI.jar'; then
  docker run --rm --entrypoint cat "$image" WebAPI.jar > "$ctx/WebAPI.orig.jar"
  python3 "$here/swap_sqlrender.py" "$ctx/WebAPI.orig.jar" "$ctx/WebAPI.jar" "$ctx/$jar_name"
  rm "$ctx/WebAPI.orig.jar" "$ctx/$jar_name"
  cat > "$ctx/Dockerfile" <<EOF
FROM $image
COPY WebAPI.jar $workdir/WebAPI.jar
EOF
else
  docker run --rm --entrypoint sh "$image" -c 'ls WEB-INF/lib/SqlRender-*.jar' >/dev/null
  cat > "$ctx/Dockerfile" <<EOF
FROM $image
USER root
RUN rm WEB-INF/lib/SqlRender-*.jar
COPY $jar_name $workdir/WEB-INF/lib/$jar_name
EOF
fi

docker build -q -t "$tag" "$ctx" >/dev/null

# Check the result: no SqlRender jar left, ours present.
docker run --rm --entrypoint sh "$tag" -c '
  if [ -f WebAPI.jar ]; then
    unzip -l WebAPI.jar 2>/dev/null | grep -q "BOOT-INF/lib/SqlRender-" && exit 1
    unzip -l WebAPI.jar 2>/dev/null | grep -q "BOOT-INF/lib/'"$jar_name"'" || exit 2
  else
    ls WEB-INF/lib/SqlRender-*.jar >/dev/null 2>&1 && exit 1
    test -f WEB-INF/lib/'"$jar_name"' || exit 2
  fi' || { echo "SqlRender was not replaced in $tag" >&2; exit 1; }
echo "built $tag from $image with $jar_name"
