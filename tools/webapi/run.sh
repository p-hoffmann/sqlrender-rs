#!/usr/bin/env bash
# Usage: tools/webapi/run.sh <WebAPI image> <output directory>
#
# Starts a fresh Broadsea demo database (Eunomia CDM with Achilles results, registered in WebAPI
# as source EUNOMIA) and the given WebAPI image, runs scenarios.py against it, and writes
# results.json and webapi.log to the output directory. Everything it starts is removed at the end.
#
# WebAPI 3 (an executable WebAPI.jar) gets database login for a user `ci` with the roles the
# scenarios need; WebAPI 2 runs with its default DisabledSecurity.
set -euo pipefail

image=$1
out=$(mkdir -p "$2" && cd "$2" && pwd)
here=$(cd "$(dirname "$0")" && pwd)
atlasdb=${ATLASDB_IMAGE:-ohdsi/broadsea-atlasdb:2.3.0}
id=sqlrw-$$
net=$id-net
db=$id-db
api=$id-webapi

cleanup() {
  docker logs "$api" > "$out/webapi.log" 2>&1 || true
  docker rm -f "$api" "$db" >/dev/null 2>&1 || true
  docker network rm "$net" >/dev/null 2>&1 || true
}
trap cleanup EXIT

psql() { docker exec -i "$db" psql -U postgres -v ON_ERROR_STOP=1 -q "$@"; }

docker network create "$net" >/dev/null
# The demo database registers its source with host name broadsea-atlasdb.
docker run -d --name "$db" --network "$net" --network-alias broadsea-atlasdb \
  -e POSTGRES_PASSWORD=mypass "$atlasdb" >/dev/null
for _ in $(seq 60); do docker exec "$db" pg_isready -U postgres -q && break; sleep 2; done
docker exec "$db" pg_isready -U postgres -q

common=(
  -e JAVA_OPTS="-Xmx1500m"
  -e DATASOURCE_URL="jdbc:postgresql://broadsea-atlasdb:5432/postgres"
  -e DATASOURCE_USERNAME=postgres -e DATASOURCE_PASSWORD=mypass
  -e DATASOURCE_OHDSI_SCHEMA=webapi
)
login=()
if docker run --rm --entrypoint sh "$image" -c 'test -f WebAPI.jar'; then
  # WebAPI 3: database authentication against webapi_auth.auth_user.
  psql <<'SQL'
CREATE EXTENSION IF NOT EXISTS pgcrypto;
CREATE SCHEMA webapi_auth;
CREATE TABLE webapi_auth.auth_user (
  login varchar(255) PRIMARY KEY, first_name varchar(255), middle_name varchar(255),
  last_name varchar(255), password_hash varchar(255) NOT NULL,
  enabled boolean NOT NULL DEFAULT true, failed_attempts int NOT NULL DEFAULT 0,
  locked_until timestamp);
INSERT INTO webapi_auth.auth_user (login, password_hash)
VALUES ('ci', '{bcrypt}' || crypt('ci', gen_salt('bf', 10)));
SQL
  extra=(
    -e SPRING_FLYWAY_USER=postgres -e SPRING_FLYWAY_PASSWORD=mypass
    -e SPRING_FLYWAY_TABLE=flyway_schema_history
    -e SECURITY_AUTH_DB_ENABLED=true
    -e SECURITY_AUTH_DB_DATASOURCE_URL="jdbc:postgresql://broadsea-atlasdb:5432/postgres"
    -e SECURITY_AUTH_DB_DATASOURCE_USERNAME=postgres
    -e SECURITY_AUTH_DB_DATASOURCE_PASSWORD=mypass
    -e SECURITY_AUTH_DB_DATASOURCE_SCHEMA=webapi_auth
    -e "SECURITY_DEFAULTROLES=public,Atlas users,Source user (EUNOMIA)"
  )
  login=(--login ci --password ci)
else
  # WebAPI 2: DisabledSecurity (the default).
  extra=(
    -e FLYWAY_DATASOURCE_URL="jdbc:postgresql://broadsea-atlasdb:5432/postgres"
    -e FLYWAY_DATASOURCE_USERNAME=postgres -e FLYWAY_DATASOURCE_PASSWORD=mypass
    -e FLYWAY_SCHEMAS=webapi -e FLYWAY_PLACEHOLDERS_OHDSISCHEMA=webapi
    -e FLYWAY_TABLE=flyway_schema_history
    -e SPRING_JPA_PROPERTIES_HIBERNATE_DEFAULT_SCHEMA=webapi
    -e SPRING_BATCH_REPOSITORY_TABLEPREFIX=webapi.BATCH_
  )
fi

docker run -d --name "$api" --network "$net" -p 127.0.0.1::8080 "${common[@]}" "${extra[@]}" \
  "$image" >/dev/null
port=$(docker port "$api" 8080/tcp | head -1 | sed 's/.*://')
base="http://127.0.0.1:$port/WebAPI"
echo "waiting for $image on $base"
for _ in $(seq 200); do
  [ "$(curl -s -o /dev/null -w '%{http_code}' "$base/info")" = 200 ] && break
  if [ -z "$(docker ps -q -f name="^$api$")" ]; then echo "WebAPI exited" >&2; exit 1; fi
  sleep 3
done
curl -sf "$base/info" >/dev/null
echo "WebAPI is up"

python3 "$here/scenarios.py" "$base" "$out/results.json" "${login[@]}"
