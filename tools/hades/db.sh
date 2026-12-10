#!/usr/bin/env bash
# Usage: tools/hades/db.sh start|stop
#
# Local stand-ins for the workflow's service containers: PostgreSQL on 5432 and SQL Server on
# 1433, with the credentials of env.sh.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
. "$here/env.sh"
case "${1:-}" in
  start)
    docker run -d --name hades-postgres -p 127.0.0.1:5432:5432 \
      -e POSTGRES_PASSWORD="$HADES_PG_PASSWORD" postgres:16 >/dev/null
    docker run -d --name hades-mssql -p 127.0.0.1:1433:1433 -e ACCEPT_EULA=Y \
      -e MSSQL_SA_PASSWORD="$HADES_MSSQL_PASSWORD" mcr.microsoft.com/mssql/server:2022-latest >/dev/null
    for _ in $(seq 60); do docker exec hades-postgres pg_isready -U postgres -q && break; sleep 2; done
    for _ in $(seq 60); do
      docker exec hades-mssql /opt/mssql-tools18/bin/sqlcmd -C -S localhost -U sa \
        -P "$HADES_MSSQL_PASSWORD" -Q 'SELECT 1' -b -o /dev/null && break
      sleep 3
    done
    ;;
  stop)
    docker rm -f hades-postgres hades-mssql >/dev/null 2>&1 || true
    ;;
  *)
    echo "usage: $0 start|stop" >&2
    exit 2
    ;;
esac
