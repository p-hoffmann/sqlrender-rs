#!/usr/bin/env python3
"""Run WebAPI features that go through SqlRender against the Eunomia demo source.

Usage: scenarios.py <WebAPI base URL> <out.json> [--login L --password P]

Writes one entry per scenario: its normalised result, or {"error": ...}. Results hold no ids,
dates or timings, so a run against stock WebAPI and a run against WebAPI with the sqlrender-rs
jar can be compared with compare.py.

Each feature builds SQL with SqlRender (render, translate to the source dialect, split) and runs
it on the source: cohort generation, inclusion and demographics reports, incidence rates,
cohort pathways, cohort characterization, vocabulary search and concept set resolution, the
Data Sources reports over Achilles results, and the /sqlrender/translate endpoint.
"""

import argparse
import json
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

SOURCE = "EUNOMIA"
POLL_SECONDS = 600

# Statements in the style of OHDSI's SQL, translated by /sqlrender/translate to each dialect.
TRANSLATE_SQL = [
    "SELECT TOP 10 person_id, DATEADD(day, 30, observation_period_start_date) AS d "
    "FROM @cdm.observation_period;",
    "SELECT DATEDIFF(day, MIN(drug_era_start_date), MAX(drug_era_end_date)) AS span, "
    "COUNT_BIG(*) AS n FROM @cdm.drug_era GROUP BY person_id HAVING COUNT(*) > 1;",
    "IF OBJECT_ID('tempdb..#codesets', 'U') IS NOT NULL DROP TABLE #codesets;\n"
    "CREATE TABLE #codesets (codeset_id int NOT NULL, concept_id bigint NOT NULL);\n"
    "INSERT INTO #codesets (codeset_id, concept_id) SELECT 0, concept_id FROM @cdm.concept "
    "WHERE concept_id IN (1124300);\n"
    "TRUNCATE TABLE #codesets; DROP TABLE #codesets;",
    "SELECT ISNULL(CAST(gender_concept_id AS VARCHAR), '') + '-' + CAST(year_of_birth AS VARCHAR) "
    "AS k, GETDATE() AS now INTO #t FROM @cdm.person WHERE year_of_birth >= 1950;",
]
TRANSLATE_DIALECTS = [
    "postgresql", "oracle", "sql server", "pdw", "redshift", "snowflake", "spark",
    "bigquery", "synapse", "sqlite", "netezza", "impala", "hive", "duckdb", "iris",
]

GI_BLEED = 192671
VOLATILE = {
    "id", "generationId", "executionId", "jobExecutionId", "createdDate", "modifiedDate",
    "createdBy", "modifiedBy", "startTime", "endTime", "startDate", "endDate",
    "executionDuration", "time", "hashCode", "sessionId", "ccGenerateId", "tags", "version",
    "lastExecution", "analysisId", "sourceId", "cohortDefinitionId", "jobInstance",
    "jobParameters", "status", "exitStatus", "exitMessage", "isCanceled", "isValid",
}


class WebApi:
    def __init__(self, base, login=None, password=None):
        self.base = base.rstrip("/")
        self.headers = {"Content-Type": "application/json", "Accept": "application/json"}
        if login:
            body = urllib.parse.urlencode({"login": login, "password": password}).encode()
            req = urllib.request.Request(
                self.base + "/user/login/db", data=body, method="POST",
                headers={"Content-Type": "application/x-www-form-urlencoded"})
            with urllib.request.urlopen(req) as r:
                token = r.headers.get("Bearer") or json.load(r).get("jwt")
            if not token:
                raise RuntimeError("login returned no token")
            self.headers["Authorization"] = "Bearer " + token

    def call(self, method, path, body=None):
        data = None if body is None else json.dumps(body).encode()
        req = urllib.request.Request(self.base + path, data=data, method=method,
                                     headers=self.headers)
        try:
            with urllib.request.urlopen(req) as r:
                text = r.read().decode()
        except urllib.error.HTTPError as e:
            raise RuntimeError(f"{method} {path}: HTTP {e.code}: {e.read().decode()[:500]}")
        return json.loads(text) if text.strip() else None

    def get(self, path):
        return self.call("GET", path)

    def post(self, path, body=None):
        return self.call("POST", path, {} if body is None else body)

    def put(self, path, body):
        return self.call("PUT", path, body)


# This run's tag, which makes the names of what the scenarios create unique; results show it
# as <tag>, so runs compare equal.
TAG = str(int(time.time()))


def strip(value):
    """Drop volatile keys recursively, mask the run tag and sort lists of scalars and of dicts."""
    if isinstance(value, str):
        return value.replace(TAG, "<tag>")
    if isinstance(value, dict):
        return {k: strip(v) for k, v in sorted(value.items()) if k not in VOLATILE}
    if isinstance(value, list):
        items = [strip(v) for v in value]
        return sorted(items, key=lambda v: json.dumps(v, sort_keys=True))
    if isinstance(value, float):
        return round(value, 6)
    return value


def poll(fetch, done, what):
    deadline = time.time() + POLL_SECONDS
    while time.time() < deadline:
        value = fetch()
        state = done(value)
        if state == "FAILED":
            raise RuntimeError(f"{what} failed: {json.dumps(value)[:1000]}")
        if state:
            return value
        time.sleep(3)
    raise RuntimeError(f"{what} did not finish in {POLL_SECONDS} s")


def cohort_expression(concept_id, name, domain):
    return {
        "ConceptSets": [{"id": 0, "name": name, "expression": {"items": [
            {"concept": {"CONCEPT_ID": concept_id}, "includeDescendants": True,
             "isExcluded": False, "includeMapped": False}]}}],
        "PrimaryCriteria": {
            "CriteriaList": [{domain: {"CodesetId": 0}}],
            "ObservationWindow": {"PriorDays": 0, "PostDays": 0},
            "PrimaryCriteriaLimit": {"Type": "All"},
        },
        "QualifiedLimit": {"Type": "First"},
        "ExpressionLimit": {"Type": "All"},
        "InclusionRules": [],
        "CensoringCriteria": [],
        "CollapseSettings": {"CollapseType": "ERA", "EraPad": 0},
        "CensorWindow": {},
        "cdmVersionRange": ">=5.0.0",
    }


class Scenarios:
    def __init__(self, api, tag):
        self.api = api
        self.v3 = str(api.get("/info").get("version", "")).startswith("3")
        self.tag = tag
        self.cohorts = {}

    def translate(self):
        out = {}
        for i, sql in enumerate(TRANSLATE_SQL):
            for dialect in TRANSLATE_DIALECTS:
                try:
                    r = self.api.post("/sqlrender/translate", {
                        "SQL": sql, "targetdialect": dialect, "parameters": {"cdm": "demo_cdm"}})
                    out[f"{i}/{dialect}"] = r.get("targetSQL")
                except RuntimeError as e:
                    out[f"{i}/{dialect}"] = {"error": str(e)}
        return out

    def vocabulary(self):
        search = self.api.post(f"/vocabulary/{SOURCE}/search",
                               {"QUERY": "diclofenac", "DOMAIN_ID": ["Drug"]})
        expr = {"items": [{"concept": {"CONCEPT_ID": 1124300}, "includeDescendants": True,
                           "isExcluded": False, "includeMapped": True}]}
        resolved = self.api.post(f"/vocabulary/{SOURCE}/resolveConceptSetExpression", expr)
        descendants = self.api.get(f"/vocabulary/{SOURCE}/concept/{GI_BLEED}/descendants")
        return {
            "search": sorted(c["CONCEPT_ID"] for c in search),
            "resolve": sorted(resolved),
            "descendants": sorted(c["CONCEPT_ID"] for c in descendants),
        }

    def data_sources(self):
        out, failed = {}, []
        for report in ("dashboard", "person", "datadensity", "observationPeriod", "death",
                       "condition", "drug", "procedure", "visit", "measurement", "observation",
                       f"condition/{GI_BLEED}", "drug/1124300"):
            try:
                out[report] = strip(self.api.get(f"/cdmresults/{SOURCE}/{report}"))
            except RuntimeError as e:
                failed.append(str(e))
        if failed:
            raise RuntimeError("; ".join(failed))
        return out

    def create_cohort(self, key, concept_id, domain):
        name = f"sqlrender-rs {self.tag} {key}"
        expr = cohort_expression(concept_id, key, domain)
        created = self.api.post("/cohortdefinition/", {
            "name": name, "expressionType": "SIMPLE_EXPRESSION", "expression": expr})
        self.cohorts[key] = created["id"]
        return created["id"]

    def generate_cohort(self, cid):
        self.api.get(f"/cohortdefinition/{cid}/generate/{SOURCE}")

        def fetch():
            return self.api.get(f"/cohortdefinition/{cid}/info")

        def done(infos):
            states = [i.get("status") for i in infos]
            if "FAILED" in states or any(i.get("failMessage") for i in infos):
                return "FAILED"
            return bool(infos) and all(s == "COMPLETE" for s in states)

        info = poll(fetch, done, f"cohort {cid} generation")
        return [{"personCount": i["personCount"], "recordCount": i["recordCount"]} for i in info]

    def cohorts_scenario(self):
        out = {}
        out["demo diclofenac"] = self.generate_cohort(1)
        self.cohorts["diclofenac"] = 1
        gi = self.create_cohort("gi bleed", GI_BLEED, "ConditionOccurrence")
        out["gi bleed"] = self.generate_cohort(gi)
        cel = self.create_cohort("celecoxib", 1118084, "DrugExposure")
        out["celecoxib"] = self.generate_cohort(cel)
        for key in ("diclofenac", "gi bleed"):
            cid = self.cohorts[key]
            try:  # WebAPI 3
                report = self.api.get(f"/cohortdefinition/{cid}/report/{SOURCE}/inclusion?mode=0")
            except RuntimeError as e:
                if "HTTP 404" not in str(e):
                    raise
                report = self.api.get(f"/cohortdefinition/{cid}/report/{SOURCE}?mode=0")  # WebAPI 2
            out[f"{key}/inclusion"] = strip(report)
            info = self.api.get(f"/cohortdefinition/{cid}/info")
            gen = [i["ccGenerateId"] for i in info if i.get("ccGenerateId")] if self.v3 else []
            if gen:  # WebAPI 3 only
                out[f"{key}/demographics"] = strip(self.api.get(
                    f"/cohortdefinition/{cid}/report/{SOURCE}/demographics?ccGenerateId={gen[0]}"))
        return out

    def incidence_rates(self):
        expr = {
            "ConceptSets": [], "targetIds": [self.cohorts["diclofenac"], self.cohorts["celecoxib"]],
            "outcomeIds": [self.cohorts["gi bleed"]],
            "timeAtRisk": {"start": {"DateField": "StartDate", "Offset": 0},
                           "end": {"DateField": "EndDate", "Offset": 0}},
            "studyWindow": None, "strata": [],
        }
        ir = self.api.post("/ir/", {"name": f"sqlrender-rs {self.tag} ir",
                                    "expression": json.dumps(expr)})
        iid = ir["id"]
        self.api.get(f"/ir/{iid}/execute/{SOURCE}")

        def done(infos):
            states = [i["executionInfo"]["status"] for i in infos]
            if "FAILED" in states or "ERROR" in states:
                return "FAILED"
            return bool(infos) and all(s == "COMPLETE" for s in states)

        poll(lambda: self.api.get(f"/ir/{iid}/info"), done, "incidence rate analysis")
        out = {}
        for target in expr["targetIds"]:
            report = self.api.get(
                f"/ir/{iid}/report/{SOURCE}?targetId={target}&outcomeId={self.cohorts['gi bleed']}")
            out[str(expr["targetIds"].index(target))] = strip(report)
        return out

    def pathways(self):
        body = {
            "name": f"sqlrender-rs {self.tag} pathway",
            "targetCohorts": [{"id": self.cohorts["diclofenac"], "name": "diclofenac"}],
            "eventCohorts": [{"id": self.cohorts["gi bleed"], "name": "gi bleed"},
                             {"id": self.cohorts["celecoxib"], "name": "celecoxib"}],
            "combinationWindow": 3, "minSegmentLength": 0, "minCellCount": 0, "maxDepth": 5,
            "allowRepeats": False,
        }
        pw = self.api.post("/pathway-analysis/", body)
        pid = pw["id"]
        self.api.post(f"/pathway-analysis/{pid}/generation/{SOURCE}")
        gens = poll(lambda: self.api.get(f"/pathway-analysis/{pid}/generation"),
                    lambda g: "FAILED" if any(x["status"] == "FAILED" for x in g)
                    else bool(g) and all(x["status"] == "COMPLETED" for x in g),
                    "pathway analysis")
        result = self.api.get(f"/pathway-analysis/generation/{gens[0]['id']}/result")
        return strip(result)

    def characterization(self):
        analyses = self.api.get("/feature-analysis?size=200")
        content = analyses.get("content", analyses) if isinstance(analyses, dict) else analyses
        wanted = {"Demographics Gender", "Demographics Age Group", "Charlson Index",
                  "Condition Group Era Long Term", "Drug Group Era Short Term"}
        fas = [{"id": a["id"]} for a in content if a.get("name") in wanted]
        if len(fas) != len(wanted):
            raise RuntimeError(f"feature analyses not found: {wanted}")
        body = {
            "name": f"sqlrender-rs {self.tag} cc",
            "cohorts": [{"id": self.cohorts["diclofenac"]}, {"id": self.cohorts["celecoxib"]}],
            "featureAnalyses": fas, "parameters": [], "stratas": [], "strataConceptSets": [],
            "strataOnly": False,
        }
        cc = self.api.post("/cohort-characterization/", body)
        cid = cc["id"]
        self.api.post(f"/cohort-characterization/{cid}/generation/{SOURCE}")
        gens = poll(lambda: self.api.get(f"/cohort-characterization/{cid}/generation"),
                    lambda g: "FAILED" if any(x["status"] == "FAILED" for x in g)
                    else bool(g) and all(x["status"] == "COMPLETED" for x in g),
                    "cohort characterization")
        gid = gens[0]["id"]
        count = self.api.get(f"/cohort-characterization/generation/{gid}/result/count")
        result = self.api.post(f"/cohort-characterization/generation/{gid}/result",
                               {"thresholdValuePct": 0.0, "showEmptyResults": False})
        return {"count": count, "result": strip(result)}


def main():
    p = argparse.ArgumentParser()
    p.add_argument("base")
    p.add_argument("out")
    p.add_argument("--login")
    p.add_argument("--password")
    p.add_argument("--only", help="comma-separated scenario names")
    args = p.parse_args()

    api = WebApi(args.base, args.login, args.password)
    s = Scenarios(api, TAG)
    order = [("translate", s.translate), ("vocabulary", s.vocabulary),
             ("data_sources", s.data_sources), ("cohorts", s.cohorts_scenario),
             ("incidence_rates", s.incidence_rates), ("pathways", s.pathways),
             ("characterization", s.characterization)]
    only = set(args.only.split(",")) if args.only else None
    results = {}
    for name, fn in order:
        if only and name not in only:
            continue
        t = time.time()
        try:
            results[name] = fn()
            print(f"{name}: ok ({time.time() - t:.0f} s)", flush=True)
        except Exception as e:  # noqa: BLE001 - every failure is recorded and reported
            results[name] = {"error": str(e)}
            print(f"{name}: ERROR {e}", flush=True)
    with open(args.out, "w") as f:
        json.dump(results, f, indent=1, sort_keys=True)
    sys.exit(1 if any(isinstance(v, dict) and "error" in v for v in results.values()) else 0)


if __name__ == "__main__":
    main()
