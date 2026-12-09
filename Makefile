SQLRENDER ?= ../SqlRender

.PHONY: fixtures
fixtures:
	Rscript tools/record_sqlrender_fixtures.R $(SQLRENDER) fixtures/sqlrender
	python3 -I tools/record_sqlglot_vectors.py

.PHONY: record-patterns
record-patterns:
	Rscript tools/record_pattern_corpus.R $(SQLRENDER) fixtures/sqlrender/patterns.json

# SqlRender's jar from its R package, used only to record fixtures.
SQLRENDER_JAR ?= $(shell Rscript -e 'cat(system.file("java", "SqlRender.jar", package = "SqlRender"))')

.PHONY: record-spark-insert
record-spark-insert:
	java -cp $(SQLRENDER_JAR) tools/record_spark_insert.java fixtures/sqlrender/spark_insert.json
